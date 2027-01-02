//! The one table. A row is never removed after its method ran: it is what stops
//! the same payment from being used again, and the record of what was charged.

use v2_db_use::{Arg, Col, Fun, Function, Table, Tenant, change, find, none, put, remove};

pub(crate) const PAYMENTS: &str = "v2_payments";

pub(crate) const ID: Col = Col::text("id");
pub(crate) const TENANT: Col = Col::text("tenant");
pub(crate) const PERSON: Col = Col::text("person");
pub(crate) const BINDING: Col = Col::text("binding");
pub(crate) const OPERATION: Col = Col::text("operation");
pub(crate) const PAYER: Col = Col::text("payer");
pub(crate) const AMOUNT: Col = Col::text("amount");
pub(crate) const NETWORK: Col = Col::text("network");
pub(crate) const ASSET: Col = Col::text("asset");
/// Unique: one AP2 mandate pays once. Without one it holds the payment's own id,
/// since not every database lets several empty values stand.
pub(crate) const MANDATE: Col = Col::text("mandate");
pub(crate) const STATE: Col = Col::text("state");
pub(crate) const STATUS: Col = Col::int("status");
pub(crate) const ANSWER: Col = Col::text("answer").nullable();
pub(crate) const RECEIPT: Col = Col::text("receipt").nullable();
pub(crate) const MADE: Col = Col::time("made");
/// When an erase asked to forget who paid; `keep_days` says when that happens.
pub(crate) const FORGET: Col = Col::time("forget").nullable();

pub(crate) const CLAIM: Fun = Fun("claim");
pub(crate) const ONE: Fun = Fun("one");
pub(crate) const RELEASE: Fun = Fun("release");
pub(crate) const ANSWERED: Fun = Fun("answered");
pub(crate) const MARK: Fun = Fun("mark");

const A_ID: Arg = Arg::of("id", ID);
const A_TENANT: Arg = Arg::of("tenant", TENANT);
const A_PERSON: Arg = Arg::of("person", PERSON);
const A_BINDING: Arg = Arg::of("binding", BINDING);
const A_OPERATION: Arg = Arg::of("operation", OPERATION);
const A_PAYER: Arg = Arg::of("payer", PAYER);
const A_AMOUNT: Arg = Arg::of("amount", AMOUNT);
const A_NETWORK: Arg = Arg::of("network", NETWORK);
const A_ASSET: Arg = Arg::of("asset", ASSET);
const A_MANDATE: Arg = Arg::of("mandate", MANDATE);
const A_STATE: Arg = Arg::of("state", STATE);
const A_STATUS: Arg = Arg::of("status", STATUS);
const A_ANSWER: Arg = Arg::of("answer", ANSWER).optional();
const A_RECEIPT: Arg = Arg::of("receipt", RECEIPT).optional();

const ROW: [Col; 5] = [BINDING, STATE, STATUS, ANSWER, RECEIPT];

pub(crate) fn tables() -> [Table; 1] {
    [Table::new(PAYMENTS, Tenant::NoTenant)
        .key(ID)
        .column(TENANT)
        .column(PERSON)
        .column(BINDING)
        .column(OPERATION)
        .column(PAYER)
        .column(AMOUNT)
        .column(NETWORK)
        .column(ASSET)
        .column(MANDATE)
        .column(STATE)
        .column(STATUS)
        .column(ANSWER)
        .column(RECEIPT)
        .made_now(MADE)
        .column(FORGET)
        .unique(&[MANDATE])
        .index(&[TENANT, PERSON])
        .index(&[STATE, MADE])]
}

pub(crate) fn functions() -> Vec<Function> {
    let mut all = vec![
        // Without an update a payment that is there stays, and is not new.
        Function::new(
            CLAIM,
            &[A_ID, A_TENANT, A_PERSON, A_BINDING, A_OPERATION, A_PAYER, A_AMOUNT, A_NETWORK, A_ASSET, A_MANDATE, A_STATE],
        )
        .then(
            put(PAYMENTS, &[ID])
                .set(ID.set(A_ID))
                .set(TENANT.set(A_TENANT))
                .set(PERSON.set(A_PERSON))
                .set(BINDING.set(A_BINDING))
                .set(OPERATION.set(A_OPERATION))
                .set(PAYER.set(A_PAYER))
                .set(AMOUNT.set(A_AMOUNT))
                .set(NETWORK.set(A_NETWORK))
                .set(ASSET.set(A_ASSET))
                .set(MANDATE.set(A_MANDATE))
                .set(STATE.set(A_STATE))
                .set(STATUS.set(0))
                .set(ANSWER.set(none()))
                .set(RECEIPT.set(none()))
                .set(FORGET.set(none())),
        )
        .gives(&ROW),
        Function::new(ONE, &[A_ID]).then(find(PAYMENTS).when(ID.eq(A_ID)).limit(1)).gives(&ROW),
        // Only a claim that nothing has happened to.
        Function::new(RELEASE, &[A_ID])
            .then(remove(PAYMENTS).when(ID.eq(A_ID)).when(STATE.eq("claimed")))
            .gives_count(),
        Function::new(ANSWERED, &[A_ID, A_STATE, A_STATUS, A_ANSWER])
            .then(change(PAYMENTS).when(ID.eq(A_ID)).set(STATE.set(A_STATE)).set(STATUS.set(A_STATUS)).set(ANSWER.set(A_ANSWER)))
            .gives_count(),
        Function::new(MARK, &[A_ID, A_STATE, A_RECEIPT])
            .then(change(PAYMENTS).when(ID.eq(A_ID)).set(STATE.set(A_STATE)).set(RECEIPT.set(A_RECEIPT)))
            .gives_count(),
    ];
    all.extend(crate::person::functions());
    all.extend(crate::retention::functions());
    all.extend(crate::stuck::functions());
    all
}
