//! The functions of a library as C calls them. Each only puts its arguments in memory, and lets the runtime do the rest.

use super::*;
use crate::foreign::CShape;
use cranelift_codegen::ir::{AbiParam, ExtFuncData, InstBuilder, Signature, StackSlotData, StackSlotKind, UserExternalName, types};
use cranelift_frontend::FunctionBuilder;

/// How the C compiler passes a value.
fn passed(shape: CShape) -> Option<AbiParam> {
    Some(match shape {
        CShape::Void => return None,
        CShape::Float => AbiParam::new(types::F64),
        CShape::Bool => AbiParam::new(types::I8).uext(),
        CShape::Text | CShape::Pointer => AbiParam::new(types::I64),
        CShape::Sized(name) => {
            let ty = match name.trim_start_matches(|c: char| !c.is_ascii_digit()) {
                "8" => types::I8,
                "16" => types::I16,
                "32" => types::I32,
                _ => types::I64,
            };
            if name.starts_with('U') { AbiParam::new(ty).uext() } else { AbiParam::new(ty).sext() }
        }
    })
}

/// The code of all exported functions, and where each starts. `runtime` is how far `sorrel_call` is from the first byte.
pub(crate) fn compile(image: &Image, runtime: i64) -> Result<(Vec<u8>, Vec<u32>), String> {
    let isa = target()?;
    let pointer = isa.pointer_type();
    let mut builders = FunctionBuilderContext::new();
    let (mut code, mut offsets) = (Vec::new(), Vec::new());
    for (index, export) in image.exports.iter().enumerate() {
        let (params, result) = export.shapes(&image.types);
        let mut signature = Signature::new(isa.default_call_conv());
        signature.params = params.into_iter().filter_map(passed).collect();
        signature.returns = passed(result).into_iter().collect();
        let (count, gives) = (signature.params.len() as u32, signature.returns.first().map(|r| r.value_type));

        let mut context = cranelift_codegen::Context::new();
        context.func.signature = signature;
        let mut b = FunctionBuilder::new(&mut context.func, &mut builders);
        let start = b.create_block();
        b.append_block_params_for_function_params(start);
        b.switch_to_block(start);
        b.seal_block(start);
        // The result goes behind the arguments.
        let room = b.create_sized_stack_slot(StackSlotData::new(StackSlotKind::ExplicitSlot, (count + 1) * 8, 3));
        for (i, value) in b.block_params(start).to_vec().into_iter().enumerate() {
            b.ins().stack_store(pointer, value, room, i as i32 * 8);
        }
        let mut wanted = Signature::new(isa.default_call_conv());
        wanted.params = vec![AbiParam::new(types::I32).uext(), AbiParam::new(pointer), AbiParam::new(pointer)];
        let wanted = b.import_signature(wanted);
        let name = b.func.declare_imported_user_function(UserExternalName::new(0, 0));
        let runtime_call = b.import_function(ExtFuncData { name: ExternalName::user(name), signature: wanted, colocated: true, patchable: false });
        let which = b.ins().iconst(types::I32, index as i64);
        let args = b.ins().stack_addr(pointer, room, 0);
        let to = b.ins().stack_addr(pointer, room, count as i32 * 8);
        b.ins().call(runtime_call, &[which, args, to]);
        let results: Vec<_> = gives.map(|ty| b.ins().stack_load(pointer, ty, room, count as i32 * 8)).into_iter().collect();
        b.ins().return_(&results);
        b.finalize(isa.frontend_config());

        let compiled = context.compile(&*isa, &mut ControlPlane::default()).map_err(|e| format!("the code generator cannot handle `{}`: {:?}", export.name, e.inner))?;
        code.resize(code.len().next_multiple_of(ALIGN), 0);
        let start = code.len();
        offsets.push(start as u32);
        code.extend(compiled.code_buffer());
        for reloc in compiled.buffer.relocs() {
            let at = start + reloc.offset as usize;
            set_distance(&mut code, at, reloc.kind, runtime + reloc.addend - at as i64)?;
        }
    }
    Ok((code, offsets))
}
