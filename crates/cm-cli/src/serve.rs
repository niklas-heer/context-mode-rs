//! `mcp` and `bridge`: the two long-running commands.

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use cm_core::context::now_ms;
use cm_core::project::Project;
use cm_core::store::Stores;
use cm_core::{AgentId, Result};

use crate::app::App;
use crate::out;
use crate::stores::OwnedStores;

pub fn mcp(agent: AgentId, workspace: Option<&Path>, home: Option<PathBuf>) -> Result<()> {
    let app = App::at(home)?;
    let stores = Arc::new(OwnedStores::new(Arc::clone(&app.stores), agent));
    let services = app.services_with(agent, Arc::clone(&stores) as Arc<dyn Stores>);
    // The server also has to answer when the project or its store is missing (MC-9).
    let claimed = services
        .adapter
        .server_cwd(&app.env, workspace)
        .and_then(|cwd| Project::resolve(&cwd, &app.home))
        .and_then(|project| stores.claim(&project));
    if let Err(e) = claimed {
        out::fail(&e);
    }
    let output = TidyAfterReply::new(std::io::stdout(), &app.home);
    let served = cm_mcp::serve(
        services,
        &app.env,
        workspace,
        BufReader::new(std::io::stdin()),
        output,
    );
    stores.release();
    served
}

pub fn bridge(agent: AgentId, home: Option<PathBuf>) -> Result<()> {
    let app = App::at(home)?;
    let stores = Arc::new(OwnedStores::new(Arc::clone(&app.stores), agent));
    let services = app.services_with(agent, Arc::clone(&stores) as Arc<dyn Stores>);
    let output = TidyAfterReply::new(std::io::stdout(), &app.home);
    let served = cm_mcp::serve_bridge(
        services,
        &app.env,
        Box::new(|services, env, event| cm_hook::handle(services, env, event, now_ms())),
        BufReader::new(std::io::stdin()),
        output,
    );
    stores.release();
    served
}

/// Deletes unused project stores once, after the first reply is out (SQ-7). Agents often kill their servers, so the end
/// of the process is too late.
struct TidyAfterReply<W> {
    inner: W,
    home: Option<PathBuf>,
}

impl<W> TidyAfterReply<W> {
    fn new(inner: W, home: &Path) -> Self {
        Self {
            inner,
            home: Some(home.to_path_buf()),
        }
    }
}

impl<W: Write> Write for TidyAfterReply<W> {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.inner.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()?;
        if let Some(home) = self.home.take() {
            std::thread::spawn(move || {
                if let Err(e) = cm_store::clean_up(&home, now_ms()) {
                    out::fail(&e);
                }
            });
        }
        Ok(())
    }
}
