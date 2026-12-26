//! A written answer of `explain`, for the tests.

use v2_studio_format::Explain;

pub fn explain() -> Explain {
    serde_json::from_str(SAMPLE).expect("the sample is an answer")
}

const SAMPLE: &str = r#"{"format":1,"app":"shop","shape":"modular",
"features":[{"name":"orders"},{"name":"payments"}],
"units":[
 {"id":"orders.Orders","role":"unit","feature":"orders","at":{"file":"features/orders/unit.py","line":2},"uses":["orders.OrderService"]},
 {"id":"orders.OrderService","role":"service","feature":"orders","at":{"file":"features/orders/service.py","line":2},"uses":["payments.Payments"]},
 {"id":"payments.PaymentService","role":"service","feature":"payments","at":{"file":"features/payments/service.py","line":2}}],
"contracts":[{"id":"payments.Payments","feature":"payments","at":{"file":"features/payments/api.py","line":2},
 "service":"payments.PaymentService","used_by":["orders.OrderService"],
 "methods":[{"name":"charge","kind":"command","at":{"file":"features/payments/api.py","line":4}}]}],
"routes":[{"method":"POST","path":"/orders","handler":"orders.Orders.place","feature":"orders",
 "permission":"orders:create","at":{"file":"features/orders/unit.py","line":4},
 "input":[{"name":"order","place":"body","required":true,"schema":{"kind":"object","fields":[
   {"name":"item","required":true,"schema":{"kind":"text","max_len":20}},
   {"name":"qty","required":false,"default":"1","schema":{"kind":"int","min":1,"max":99}}]}}],
 "tables":["orders"]}]}"#;
