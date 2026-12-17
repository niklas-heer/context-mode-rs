//! The text that the model sees in place of a large result (HK-6, HK-8).

use cm_core::agent::AgentProfile;
use cm_core::consts::NAME;
use cm_core::event::{Route, ToolCall, ToolKind};
use cm_core::store::StoredSource;
use cm_core::text::{prefix, shell_quote};
use serde_json::json;

use crate::highlights::Highlights;

pub(crate) fn text(
    agent: &AgentProfile,
    route: Route,
    call: &ToolCall,
    stored: &StoredSource,
    query: &str,
    excerpt: &Highlights,
) -> String {
    let (excerpt, about) = (excerpt.text.trim_end(), &excerpt.about);
    let (id, bytes, shown) = (stored.id, stored.bytes, excerpt.len());
    let about_excerpt = if shown == 0 {
        String::new()
    } else {
        format!(", and {about}")
    };
    let query = prefix(query, 60).trim_end();
    let ways = match route {
        Route::Tools => {
            let search = agent.tool_name("ctx_search");
            let source = id.to_string();
            let ranked = json!({"queries": [query], "source": source});
            let ordered = json!({"queries": [""], "source": source});
            format!("Search it: {search} {ranked}\nRead it in order: {search} {ordered}")
        }
        Route::Shell => {
            let query = shell_quote(query);
            format!(
                "Search it: {NAME} search --source {id} {query}\nRead it in order: {NAME} search --source {id} ''"
            )
        }
        Route::Read | Route::None => match &call.kind {
            ToolKind::Read { path, .. } => {
                format!(
                    "Read a part of {path} with {}, a start line and a line limit.",
                    call.host_name
                )
            }
            _ => String::new(),
        },
    };
    let mut out = format!("[{NAME}] This result has {bytes} B. It is stored in full{about_excerpt}.\n{ways}");
    if shown > 0 {
        out.push_str("\n\n");
        out.push_str(excerpt);
    }
    out
}
