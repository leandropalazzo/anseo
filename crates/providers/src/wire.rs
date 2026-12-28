//! Story 60.4 — translate a [`ProviderRequest`] into what goes on the wire.

use serde_json::Map;
use serde_json::Value;

use crate::ProviderRequest;

/// Synthetic model-id suffixes that mean "this model, with search". They are
/// Anseo billing ids, not vendor model ids.
const SEARCH_SUFFIXES: &[&str] = &["-web_search", "-grounding"];

pub(crate) struct WireRequest {
    /// Vendor model id, synthetic suffix removed.
    pub model: String,
    /// Search was asked for by suffix or by request parameters. Each adapter
    /// attaches its own native tool.
    pub search: bool,
    /// Request parameters minus the search switches and `tools`.
    pub params: Map<String, Value>,
}

impl WireRequest {
    pub fn new(request: &ProviderRequest) -> Self {
        let base = SEARCH_SUFFIXES
            .iter()
            .find_map(|suffix| request.model.strip_suffix(suffix));
        let search = base.is_some()
            || anseo_core::request_enables_web_search_or_grounding(&request.request_parameters);
        let mut params = request
            .request_parameters
            .as_object()
            .cloned()
            .unwrap_or_default();
        for key in anseo_core::search::SEARCH_PARAMETER_KEYS {
            params.remove(*key);
        }
        // Client tools never reach a vendor.
        params.remove("tools");
        Self {
            model: base.unwrap_or(&request.model).to_string(),
            search,
            params,
        }
    }
}
