//! Callouts (plan §9.5): stages that run after policy, on results and requests that
//! need more than a rule lookup: the output sanitizer, response mocks and local holds.

pub mod chaos;
pub mod hold;
pub mod mock;
pub mod sanitizer;

use std::sync::Arc;

use crate::{Interceptor, approvals::ApprovalBroker};

/// The standard callouts with an empty mock store.
pub fn standard() -> Vec<Arc<dyn Interceptor>> {
    standard_with(&mock::MockStore::new())
}

/// The standard callouts, in order (registered after the floor and policy): mocks,
/// then the output sanitizer. No approval holds.
pub fn standard_with(mocks: &mock::MockStore) -> Vec<Arc<dyn Interceptor>> {
    standard_full(mocks, None)
}

/// The standard callouts: mocks (a mocked call never runs, so it isn't held), then
/// approval holds when there is a broker, then the output sanitizer.
pub fn standard_full(
    mocks: &mock::MockStore,
    holds: Option<Arc<dyn ApprovalBroker>>,
) -> Vec<Arc<dyn Interceptor>> {
    let mut callouts: Vec<Arc<dyn Interceptor>> =
        vec![Arc::new(mock::MockCallout::new(mocks.clone()))];
    if let Some(broker) = holds {
        callouts.push(Arc::new(hold::HoldCallout::new(broker)));
    }
    callouts.push(Arc::new(sanitizer::SanitizerCallout));
    callouts
}
