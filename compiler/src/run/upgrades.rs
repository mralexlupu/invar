//! Turns the rows of an old version of a store into those of the current one.
//!
//! Nothing here changes the file. The new rows are checked like any others, and only then replace the old ones.

use super::stores::to_cell;
use super::*;
use crate::check::{EntityStep, Source, Step as UpgradeStep, StepExpr, Upgrades, ValueStep, VariantStep};
use crate::json::Links;
use crate::storage::{Cell, File, Header, Row, Table};

/// The rows of each table, by the name of its entity type.
pub(super) type Rows = HashMap<String, Vec<Row>>;

/// A step's code, ready to run.
type Ready<'a> = HashMap<*const Expr, Value<'a>>;

impl<'a> Machine<'a, '_> {
    pub(super) fn upgrade(&mut self, upgrades: &'a Upgrades<'a>, header: &Header, file: &File, path: &str, span: Span) -> Eval<'a, Rows> {
        let program: &'a Program<'a> = self.program;
        let done = header.version as usize - 1;
        let same = |a: &[String], b: &[String]| a.len() == b.len() && a.iter().all(|line| b.contains(line));
        if !same(&header.shape, &upgrades.shapes[done]) {
            let problem = format!("its types are not those of the released version {} of `{}`", header.version, header.store);
            return Err(self.open_problem(path, &problem));
        }
        let mut rows = Rows::new();
        for step in &upgrades.steps[done].entities {
            let table: Table = stores::table_of(program, &Ty::Named(step.ty));
            rows.insert(table.name.clone(), file.rows(&table).map_err(|p| self.open_problem(path, &p))?);
        }
        for step in &upgrades.steps[done..] {
            rows = self.upgrade_once(step, rows, path, span)?;
        }
        Ok(rows)
    }

    fn upgrade_once(&mut self, step: &'a UpgradeStep<'a>, mut rows: Rows, path: &str, span: Span) -> Eval<'a, Rows> {
        let program: &'a Program<'a> = self.program;
        let mut links = Links::new();
        let mut all: Vec<(&'a EntityStep<'a>, Vec<(Rc<Entity<'a>>, Vec<Option<Cell>>)>)> = Vec::new();
        for entity_step in &step.entities {
            let mut entities = Vec::new();
            for (id, cells) in rows.remove(&program.types[entity_step.ty].name).unwrap_or_default() {
                let entity = Rc::new(Entity {
                    ty: entity_step.ty,
                    id,
                    fields: Parts::default().into(),
                    tables: Vec::new().into(),
                    stored: true.into(),
                    removed: false.into(),
                    owner: 0.into(),
                    place: 0.into(),
                });
                links.insert((entity_step.ty, id), entity.clone());
                entities.push((entity, cells));
            }
            all.push((entity_step, entities));
        }
        for (entity, cells) in all.iter_mut().flat_map(|(_, entities)| entities) {
            let fields = self.read_row(entity, &Ty::Named(entity.ty), std::mem::take(cells), &links, span)?;
            let fields = fields.map_err(|p| self.open_problem(path, &format!("it is damaged: {p}")))?;
            *entity.fields.borrow_mut() = Parts::from(fields);
        }

        let mut ready = Ready::new();
        let mut out = Rows::new();
        for (entity_step, entities) in &all {
            let Some((name, sources)) = &entity_step.to else { continue };
            let mut table = Vec::with_capacity(entities.len());
            for (entity, _) in entities {
                let old = entity.fields.borrow().clone();
                let this = Value::Entity(entity.clone());
                let mut cells = Vec::with_capacity(sources.len());
                for (field, source) in sources {
                    let value = self.upgraded(source, &old, &this, step, &mut ready, span)?;
                    let problem = |m: &Self, p: String| m.open_problem(path, &format!("`{name}` {}, `{field}`: {p}", entity.id));
                    let value = value.map_err(|p| problem(self, p))?;
                    cells.push(Some(to_cell(program, &value).map_err(|p| problem(self, format!("{p} has no place in a file")))?));
                }
                table.push((entity.id, cells));
            }
            out.insert(name.clone(), table);
        }
        // Entities can link to each other in a circle, which would keep them in memory.
        for (entity, _) in all.iter().flat_map(|(_, entities)| entities) {
            *entity.fields.borrow_mut() = Parts::default();
        }
        Ok(out)
    }

    /// The inner result says why the value does not fit, if it does not.
    fn upgraded(&mut self, source: &'a Source<'a>, old: &[Value<'a>], this: &Value<'a>, step: &'a UpgradeStep<'a>, ready: &mut Ready<'a>, span: Span) -> Eval<'a, Result<Value<'a>, String>> {
        Ok(Ok(match source {
            Source::Old(i) => return self.convert(&old[*i], step, ready, span),
            Source::Expr(expr) => self.step_value(*expr, this, ready)?,
            Source::Default(ty, None, field) => self.field_default(*ty, *field)?,
            Source::Default(ty, variant, field) => self.header_default(*ty, *variant, *field)?,
            Source::Nothing => Value::None,
        }))
    }

    fn step_value(&mut self, expr: StepExpr<'a>, old: &Value<'a>, ready: &mut Ready<'a>) -> Eval<'a> {
        let value = match ready.get(&(expr.value as *const Expr)) {
            Some(value) => value.clone(),
            None => {
                let value = self.expr(expr.value, &mut Env::default())?;
                ready.insert(expr.value, value.clone());
                value
            }
        };
        if expr.takes_old { self.call_value(&value, vec![old.clone()], expr.value.span) } else { Ok(value) }
    }

    /// Gives a value of the old version, and everything in it, the types of the new one.
    fn convert(&mut self, value: &Value<'a>, step: &'a UpgradeStep<'a>, ready: &mut Ready<'a>, span: Span) -> Eval<'a, Result<Value<'a>, String>> {
        // Most values are plain, and most steps change no value types at all.
        let mut all = |m: &mut Self, values: &[Value<'a>]| -> Eval<'a, Result<Vec<Value<'a>>, String>> {
            let mut out = Vec::with_capacity(values.len());
            for value in values {
                match m.convert(value, step, ready, span)? {
                    Ok(value) => out.push(value),
                    Err(problem) => return Ok(Err(problem)),
                }
            }
            Ok(Ok(out))
        };
        Ok(match value {
            Value::List(items) => all(self, items)?.map(Value::list),
            Value::Tuple(items) => all(self, items)?.map(|v| Value::Tuple(parts(v))),
            Value::Entry(entry) => all(self, &[entry.0.clone(), entry.1.clone()])?.map(|mut v| {
                let second = v.pop().unwrap_or(Value::None);
                Value::Entry(Arc::new((v.pop().unwrap_or(Value::None), second)))
            }),
            Value::Map(map) => {
                let mut out = crate::value::Table::default();
                for (key, value) in map.entries() {
                    match all(self, &[key.clone(), value.clone()])? {
                        Ok(mut pair) => {
                            let value = pair.pop().unwrap_or(Value::None);
                            out.set(pair.pop().unwrap_or(Value::None), value);
                        }
                        Err(problem) => return Ok(Err(problem)),
                    }
                }
                if out.entries().len() < map.entries().len() {
                    return Ok(Err("two keys of a map become the same".into()));
                }
                Ok(Value::Map(Arc::new(out)))
            }
            // Elements that become the same are one element.
            Value::Set(items) => {
                let items: Vec<Value<'a>> = items.keys().cloned().collect();
                all(self, &items)?.map(Value::set)
            }
            Value::Coll(kind, held) => {
                let mut rows = Vec::new();
                for row in crate::pieces::rows(*kind, held) {
                    match all(self, &row[kind.key()..])? {
                        Ok(row) => rows.push(row),
                        Err(problem) => return Ok(Err(problem)),
                    }
                }
                let (count, out) = (rows.len(), self.collect(*kind, rows, span)?);
                if kind.is_map() && matches!(&out, Value::Coll(_, held) if crate::pieces::length(*kind, held) < count) {
                    return Ok(Err("two keys of a map become the same".into()));
                }
                Ok(out)
            }
            Value::Distinct(id, inner) => match step.values.get(id) {
                Some(ValueStep { whole: Some(expr), .. }) => Ok(self.step_value(*expr, value, ready)?),
                found => {
                    let to = found.map_or(*id, |s| s.to);
                    self.convert(inner, step, ready, span)?.map(|v| Value::Distinct(to, Arc::new(v)))
                }
            },
            Value::Data(id, fields) => match step.values.get(id) {
                Some(ValueStep { whole: Some(expr), .. }) => Ok(self.step_value(*expr, value, ready)?),
                Some(found) => self.upgraded_all(&found.fields, fields, value, step, ready, span)?.map(|v| Value::Data(found.to, parts(v))),
                None => Ok(value.clone()),
            },
            Value::Enum(id, variant, fields) => match step.values.get(id) {
                Some(ValueStep { whole: Some(expr), .. }) => Ok(self.step_value(*expr, value, ready)?),
                Some(found) => match &found.variants[*variant] {
                    VariantStep::Replace(expr) => Ok(self.step_value(*expr, value, ready)?),
                    VariantStep::Keep(to, sources) => {
                        self.upgraded_all(sources, fields, value, step, ready, span)?.map(|v| Value::Enum(found.to, *to, parts(v)))
                    }
                },
                None => Ok(value.clone()),
            },
            _ => Ok(value.clone()),
        })
    }

    fn upgraded_all(&mut self, sources: &'a [Source<'a>], old: &[Value<'a>], this: &Value<'a>, step: &'a UpgradeStep<'a>, ready: &mut Ready<'a>, span: Span) -> Eval<'a, Result<Vec<Value<'a>>, String>> {
        let mut out = Vec::with_capacity(sources.len());
        for source in sources {
            match self.upgraded(source, old, this, step, ready, span)? {
                Ok(value) => out.push(value),
                Err(problem) => return Ok(Err(problem)),
            }
        }
        Ok(Ok(out))
    }
}
