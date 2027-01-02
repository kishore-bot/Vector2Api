//! One statement of a run, what is expected of its rows, and the reads before a value
//! that turned out to be bad.

use crate::datum::Datum;
use crate::db::Db;
use crate::driver::Driver;
use crate::failure::Failure;
use crate::gate;
use crate::program::{Expect, Program, Trip};
use crate::ready::{Ready, Variant};
use crate::retry::Pause;

use super::{Link, values_of};

impl<D: Driver, P: Pause> Db<D, P> {
    /// Runs the statement `index` alone.
    pub(super) async fn one(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        link: &mut Link<'_, D::Tx>,
        index: usize,
        slots: &[Datum],
    ) -> Result<D::Rows, Failure> {
        let statement = ready.prepared(&self.driver, &self.catalog, variant, index)?;
        let values = values_of(variant, index, slots)?;
        let result = match link {
            Link::Tx(tx) => self.driver.run(tx, statement, &values).await,
            Link::Once(begin, true) => self.driver.once_replica(*begin, statement, &values).await,
            Link::Once(begin, false) => self.driver.once(*begin, statement, &values).await,
        };
        result.map_err(|fault| self.named(&variant.program.ops[index], fault))
    }

    /// The first expectation that does not hold is the answer.
    pub(super) fn expected<'e>(
        &self,
        program: &Program,
        expects: impl IntoIterator<Item = &'e Expect>,
        results: &[Option<D::Rows>],
        slots: &[Datum],
    ) -> Result<(), Failure> {
        for expect in expects {
            if let Some(failure) = gate::expect(expect, results, slots)? {
                return Err(match failure {
                    // Not in the log: a row that is not there is an answer, not trouble.
                    Failure::Fault(fault) => self.name(&program.ops[expect.op], fault),
                    named @ (Failure::Refused(_) | Failure::Marked(..)) => named,
                });
            }
        }
        Ok(())
    }

    /// The reads of `trip` before the statement `place`, whose value is bad: they say first
    /// what they have to say. They are reads only, and nothing of them is kept.
    pub(super) async fn before(
        &self,
        ready: &Ready<D>,
        variant: &Variant<D>,
        link: &mut Link<'_, D::Tx>,
        trip: &Trip,
        place: usize,
        slots: &[Datum],
    ) -> Result<(), Failure> {
        let program = &variant.program;
        let mut results: Vec<Option<D::Rows>> = (0..program.ops.len()).map(|_| None).collect();
        for (index, result) in results.iter_mut().enumerate().take(place).skip(trip.ops.start) {
            *result = Some(self.one(ready, variant, link, index, slots).await?);
        }
        self.expected(program, trip.expects.iter().filter(|expect| expect.op < place), &results, slots)
    }
}
