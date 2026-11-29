//! The records a log holds, decoded, for the suites to check what a
//! database wrote (`logs`).

use turborel::error::Result;
use turborel::log::record::Record;
use turborel::log::{Log, Lsn};
use turborel::value::types::TypeRegistry;

/// The records in `log`, with their positions.
pub fn records(log: &dyn Log) -> Vec<(Lsn, Record)> {
    log.read_from(Lsn(0))
        .map(|r| r.map(|(lsn, bytes)| (lsn, Record::decode(&bytes, &TypeRegistry::default()).unwrap())))
        .collect::<Result<_>>()
        .unwrap()
}

/// The kinds of record in `log`, in order.
pub fn kinds(log: &dyn Log) -> Vec<String> {
    records(log).iter().map(|(_, r)| format!("{:?}", r.change).split([' ', '{']).next().unwrap().to_owned()).collect()
}
