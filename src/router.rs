//! Immutable model registry routing.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
pub struct PublicModel {
    pub id: String,
    pub ready: bool,
    pub max_model_len: u32,
    pub scheduler_mode: String,
}

pub trait RoutableModel: Send + Sync {
    fn id(&self) -> &str;
    fn is_ready(&self) -> bool;
    fn public_model(&self) -> PublicModel;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteError {
    Unknown,
    NotReady,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DuplicateModel;

pub struct Router<M: RoutableModel> {
    models: BTreeMap<String, Arc<M>>,
}

impl<M: RoutableModel> Router<M> {
    pub fn new(models: impl IntoIterator<Item = Arc<M>>) -> Result<Self, DuplicateModel> {
        let mut map = BTreeMap::new();

        for model in models {
            if map.insert(model.id().to_owned(), model).is_some() {
                return Err(DuplicateModel);
            }
        }

        Ok(Self { models: map })
    }

    pub fn route(&self, model_id: &str) -> Result<Arc<M>, RouteError> {
        let model = self
            .models
            .get(model_id)
            .cloned()
            .ok_or(RouteError::Unknown)?;

        if !model.is_ready() {
            return Err(RouteError::NotReady);
        }

        Ok(model)
    }

    pub fn lookup(&self, model_id: &str) -> Option<Arc<M>> {
        self.models.get(model_id).cloned()
    }

    pub fn models(&self) -> impl Iterator<Item = &Arc<M>> {
        self.models.values()
    }

    pub fn is_empty(&self) -> bool {
        self.models.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct MockModel {
        id: String,
        ready: AtomicBool,
    }

    impl MockModel {
        fn new(id: &str, ready: bool) -> Arc<Self> {
            Arc::new(Self {
                id: id.to_string(),
                ready: AtomicBool::new(ready),
            })
        }
    }

    impl RoutableModel for MockModel {
        fn id(&self) -> &str {
            &self.id
        }

        fn is_ready(&self) -> bool {
            self.ready.load(Ordering::SeqCst)
        }

        fn public_model(&self) -> PublicModel {
            PublicModel {
                id: self.id.clone(),
                ready: self.is_ready(),
                max_model_len: 128,
                scheduler_mode: "serial".into(),
            }
        }
    }

    #[test]
    fn routes_by_exact_id_and_readiness() {
        let alpha = MockModel::new("alpha", true);
        let beta = MockModel::new("beta", false);
        let router = Router::new([alpha.clone(), beta.clone()]).unwrap();

        assert!(Arc::ptr_eq(&router.route("alpha").unwrap(), &alpha));
        assert!(matches!(router.route("missing"), Err(RouteError::Unknown)));
        assert!(matches!(router.route("beta"), Err(RouteError::NotReady)));

        beta.ready.store(true, Ordering::SeqCst);
        assert!(Arc::ptr_eq(&router.route("beta").unwrap(), &beta));
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let duplicate = Router::new([MockModel::new("alpha", true), MockModel::new("alpha", true)]);
        assert_eq!(duplicate.err(), Some(DuplicateModel));
    }
}
