// Main sample: a small invoicing app.
// Uses proposed features that are not in SPEC.md yet: entity, action, when, rule, store, all, many ... by.

// ---------------------------------------------------------------- Facts

data Line {
    description: String
    quantity: Int
    unit_price: Money
    vat_percent: Int

    net => unit_price * quantity
    vat => net.percent(vat_percent)    // rounded to the cent on each line
    total => net + vat
}

data Issue { number: Int, on: Date, due: Date }
data Payment { amount: Money, on: Date }
data InvalidInput { message: String }

enum Status { Draft, Open, Overdue, Paid }

// ---------------------------------------------------------------- Things

entity Customer {
    var name: String
    var email: String
    invoices: many Invoice by customer

    owed => invoices.filter(i => i.issue != none).map(i => i.balance).sum()

    rule "a customer has a name": not name.is_blank()
}

entity Invoice {
    customer: Customer
    var lines: [Line] = []
    var issue: Issue? = none
    var payments: [Payment] = []

    net => lines.map(line => line.net).sum()
    vat => lines.map(line => line.vat).sum()
    total => net + vat
    paid => payments.map(payment => payment.amount).sum()
    balance => total - paid
    can_be_issued => issue == none and total > Money.zero

    rule "an issued invoice has a positive total": issue == none or total > Money.zero
    rule "only issued invoices have payments": issue != none or payments.is_empty()
    rule "payments do not exceed the total": paid <= total

    func status(today: Date): Status {
        issued = issue ?? return .Draft
        if balance == Money.zero { return .Paid }
        return if today > issued.due { .Overdue } else { .Open }
    }

    action add_line(line: Line) when issue == none and line.quantity > 0 {
        lines += [line]
    }

    action remove_line(index: Int) when issue == none {
        lines = lines.remove_at(index)
    }

    action mark_issued(number: Int, today: Date) when can_be_issued {
        issue = Issue(number, on: today, due: today.plus_days(30))
    }

    action pay(amount: Money, today: Date) when issue != none and amount > Money.zero {
        payments += [Payment(amount, on: today)]
    }
}

// ---------------------------------------------------------------- Everything the business keeps
// Saved to disk after each action. Changes made by nested actions succeed or fail together.

store Books {
    customers: all Customer
    invoices: all Invoice
    var next_number = 1

    action add_customer(name: String, email: String) {
        return customers.add(Customer(name, email))
    }

    // Fails while the customer still has invoices, because Invoice.customer is required.
    action remove_customer(customer: Customer) {
        try customers.remove(customer)
    }

    action start_invoice(customer: Customer) {
        return invoices.add(Invoice(customer))
    }

    action discard(invoice: Invoice) when invoice.issue == none {
        try invoices.remove(invoice)
    }

    // If issuing fails, the number is not used up, so there are no gaps.
    action issue(invoice: Invoice, today: Date) when invoice.can_be_issued {
        try invoice.mark_issued(next_number, today)
        next_number += 1
    }
}

// ---------------------------------------------------------------- Export

func title(invoice: Invoice) {
    issued = invoice.issue
    return if issued != none { "Invoice {issued.number}" } else { "Draft" }
}

func document(invoice: Invoice) {
    heading = [title(invoice), "To: {invoice.customer.name}", ""]
    rows = invoice.lines.map(line => "{line.quantity} x {line.description}: {line.total}")
    totals = ["", "Net: {invoice.net}", "VAT: {invoice.vat}", "Total: {invoice.total}"]
    return (heading + rows + totals).join("\n")
}

// ---------------------------------------------------------------- Window

entity Screen {
    books: Books
    var selected: Invoice? = none    // becomes none if that invoice is discarded

    var customer_name = ""
    var customer_email = ""

    var description = ""
    var quantity = "1"
    var price = ""
    var vat_percent = "20"

    var received = ""

    func add_customer() {
        _ = try books.add_customer(customer_name, customer_email)
        customer_name = ""
        customer_email = ""
    }

    func start_invoice(customer: Customer) {
        selected = try books.start_invoice(customer)
    }

    func add_line(invoice: Invoice) {
        line = Line(
            description: description,
            quantity: Int.parse(quantity) ?? fail InvalidInput("Quantity must be a whole number"),
            unit_price: Money.parse(price) ?? fail InvalidInput("Price must be an amount"),
            vat_percent: Int.parse(vat_percent) ?? fail InvalidInput("VAT must be a whole number"),
        )
        try invoice.add_line(line)
        description = ""
        quantity = "1"
        price = ""
    }

    func take_payment(invoice: Invoice) {
        amount = Money.parse(received) ?? fail InvalidInput("Payment must be an amount")
        try invoice.pay(amount, ui.today)
        received = ""
    }

    func export(invoice: Invoice) {
        path = try ui.ask_save_path("{title(invoice)}.txt") ?? return
        try fs.write_text(path, document(invoice))
    }

    view {
        Row(spacing: 16) {
            sidebar()
            invoice = selected
            if invoice != none { editor(invoice) } else { Text("Select or start an invoice") }
        }
    }

    view sidebar() {
        Column(width: 260, spacing: 6) {
            for customer in books.customers {
                Row(key: customer.id) {
                    Text("{customer.name}, owes {customer.owed}")
                    Spacer()
                    Button("New invoice", () => try start_invoice(customer))
                }
                for invoice in customer.invoices {
                    ListItem("{title(invoice)}, {invoice.status(ui.today)}", key: invoice.id,
                        selected: invoice == selected, on_click: () => { selected = invoice })
                }
            }
            TextField(bind: customer_name, hint: "Customer name")
            TextField(bind: customer_email, hint: "Email")
            Button("Add customer", add_customer)
        }
    }

    view editor(invoice: Invoice) {
        Column(grow: 1, spacing: 8) {
            Heading("{title(invoice)} for {invoice.customer.name}")

            for (index, line) in invoice.lines.enumerate() {
                Row {
                    Text("{line.quantity} x {line.description}")
                    Spacer()
                    Text("{line.total}")
                    Button("Remove", action: invoice.remove_line(index))
                }
            }

            if invoice.issue == none {
                Row(spacing: 6) {
                    TextField(bind: description, hint: "Description", grow: 1)
                    TextField(bind: quantity, width: 50)
                    TextField(bind: price, hint: "Price", width: 90)
                    TextField(bind: vat_percent, hint: "VAT %", width: 50)
                    Button("Add line", () => try add_line(invoice))
                }
            } else {
                Row(spacing: 6) {
                    TextField(bind: received, hint: "Amount received")
                    Button("Record payment", () => try take_payment(invoice))
                }
            }

            Text("Net {invoice.net}   VAT {invoice.vat}   Total {invoice.total}   Due {invoice.balance}")

            // `action:` describes a call without running it. The button is disabled while `when` is false.
            Row(spacing: 6) {
                Button("Issue", action: books.issue(invoice, ui.today))
                Button("Discard", action: books.discard(invoice))
                Button("Export", () => try export(invoice))
            }
        }
    }
}

books = try Books.open("books.db")
try ui.run("Invoices", Screen(books))

// ---------------------------------------------------------------- Tests

const DAY = Date(2027, 1, 15)
const DESIGN = Line("Design", quantity: 2, unit_price: Money(50), vat_percent: 20)    // 120 with VAT

test "an empty invoice cannot be issued" {
    books = Books.in_memory()
    invoice = try books.start_invoice(try books.add_customer("Acme", "billing@acme.example"))
    assert books.issue(invoice, DAY) fails NotAllowed
    assert books.next_number == 1
}

test "an overpayment is refused and undone" {
    books = Books.in_memory()
    invoice = try books.start_invoice(try books.add_customer("Acme", "billing@acme.example"))
    try invoice.add_line(DESIGN)
    try books.issue(invoice, DAY)
    assert invoice.pay(Money(121), DAY) fails RuleBroken
    assert invoice.payments.is_empty()
    try invoice.pay(Money(120), DAY)
    assert invoice.status(DAY) == .Paid
}

test "an unpaid invoice becomes overdue after 30 days" {
    books = Books.in_memory()
    invoice = try books.start_invoice(try books.add_customer("Acme", "billing@acme.example"))
    try invoice.add_line(DESIGN)
    try books.issue(invoice, DAY)
    assert invoice.status(DAY.plus_days(30)) == .Open
    assert invoice.status(DAY.plus_days(31)) == .Overdue
}

test "a customer with invoices cannot be removed" {
    books = Books.in_memory()
    customer = try books.add_customer("Acme", "billing@acme.example")
    _ = try books.start_invoice(customer)
    assert books.remove_customer(customer) fails StillReferenced
}
