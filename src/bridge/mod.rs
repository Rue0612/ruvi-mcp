//! The MCP server one agent talks to: Ruvi's editor as MCP tools.

mod params;
mod tools;

use std::path::PathBuf;

use rmcp::handler::server::tool::ToolRouter;
use rmcp::model::{
    Implementation, InitializeRequestParams, InitializeResult, ServerCapabilities, ServerConfig,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData, RoleServer, ServerHandler, tool_handler};

use crate::approvals::{self, Answer, Approvals};
use crate::host::Host;
use crate::protocol::{ConfirmResult, methods};
use crate::reviews::Reviews;

/// Shown to agents once per connection, after `initialize`.
const INSTRUCTIONS: &str = "Tools to work with the user's Ruvi editor. Lines and columns are \
    0-based and columns count characters. Paths are relative to the project root or absolute. \
    propose_edit opens Ruvi's review: nothing changes until the user accepts, and the call \
    answers with the user's decision.";

/// What the plugin learned from Ruvi's `initialize`.
#[derive(Clone, Debug)]
pub struct Session {
    pub root: Option<PathBuf>,
    pub data_dir: PathBuf,
}

/// One agent connection.
#[derive(Clone)]
pub struct Bridge {
    host: Host,
    session: Session,
    reviews: Reviews,
    approvals: Approvals,
    tool_router: ToolRouter<Self>,
}

impl Bridge {
    #[must_use]
    pub fn new(host: Host, session: Session, reviews: Reviews) -> Self {
        let approvals = Approvals::new(&session.data_dir);
        Self {
            host,
            session,
            reviews,
            approvals,
            tool_router: Self::tool_router(),
        }
    }

    /// Asks the user whether `client` may connect, unless it is always
    /// allowed. `Ok(())` when it may.
    async fn approve(&self, client: &Implementation) -> Result<(), ErrorData> {
        if self.approvals.is_always_allowed(&client.name) {
            return Ok(());
        }
        let question = approvals::question(&client.name, &client.version);
        let answer: ConfirmResult = self
            .host
            .request(methods::UI_CONFIRM, &question)
            .await
            .map_err(|err| {
                ErrorData::internal_error(format!("cannot ask the user: {err}"), None)
            })?;
        match Answer::from_choice(answer.choice.as_deref()) {
            Answer::Once => Ok(()),
            Answer::Always => {
                if let Err(err) = self.approvals.allow_always(&client.name) {
                    eprintln!("ruvi-mcp: cannot remember {}: {err}", client.name);
                }
                Ok(())
            }
            Answer::Deny => Err(ErrorData::invalid_request(
                "the user denied this connection in Ruvi",
                None,
            )),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Bridge {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::from_build_env())
            .with_instructions(INSTRUCTIONS)
    }

    async fn initialize(
        &self,
        request: InitializeRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<InitializeResult, ErrorData> {
        self.approve(&request.client_info).await?;
        context.peer.set_peer_info(request.clone());
        self.negotiate_initialize(&request)
    }
}
