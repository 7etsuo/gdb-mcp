use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use rmcp::ServerHandler;
use rmcp::model::{CallToolResult, Content, LoggingMessageNotificationParam, ServerCapabilities, ServerInfo};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::handler::server::tool::Parameters;
use rmcp_macros::tool;

use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

use crate::mi::output::{AsyncClass, OutOfBandRecord};

/// Common parameters for any tool that requires an active GDB session.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct SessionIdParams {
    /// The unique ID of the debug session (returned by create_session).
    /// All subsequent operations (step, breakpoints, memory, registers, etc.) require this ID.
    pub session_id: String,
}

/// Parameters for `get_register_names`.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct GetRegisterNamesParams {
    /// ID of the debug session (from create_session).
    pub session_id: String,
    /// Optional list of register numbers (0-based indices) to retrieve names for.
    /// When omitted or null, returns the full list of **meaningful** register names
    /// recognized by the target (empty/placeholder names are filtered out on the server).
    /// This is the most common and useful mode for agents.
    pub reg_list: Option<Vec<u64>>,
}

/// Parameters for `get_registers` (register values + names).
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct GetRegistersParams {
    /// ID of the debug session (from create_session).
    pub session_id: String,
    /// Optional list of register numbers (0-based indices) to read.
    /// When omitted or null, returns values for every register the target exposes.
    pub reg_list: Option<Vec<u64>>,
}

/// Parameters for queries that can target a specific stack frame (e.g. local variables).
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct FrameParams {
    /// The unique ID of the debug session.
    pub session_id: String,
    /// Optional frame number (0 = current / innermost frame).
    /// When omitted, the target frame defaults to the current frame selected in GDB.
    pub frame_id: Option<u64>,
}

/// Parameters for setting a breakpoint.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct SetBreakpointParams {
    /// ID of the debug session.
    pub session_id: String,
    /// Source file path (relative or absolute).
    pub file: String,
    /// 1-based line number in the file.
    pub line: u64,
}

/// Parameters for deleting one or more breakpoints.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct DeleteBreakpointsParams {
    /// ID of the debug session.
    pub session_id: String,
    /// List of breakpoint numbers (as strings) to delete.
    pub breakpoints: Vec<String>,
}

/// Parameters for reading raw memory.
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[schemars(required)]
pub struct ReadMemoryParams {
    /// ID of the debug session.
    pub session_id: String,
    /// Starting address (hex or decimal, e.g. "0x7fff1234" or "140733193388084").
    pub address: String,
    /// Number of bytes to read.
    pub count: u64,
    /// Optional byte offset from the address.
    pub offset: Option<i64>,
}

/// Full parameters for creating a new GDB session (the most complex tool).
#[derive(Debug, Clone, Default, serde::Deserialize, schemars::JsonSchema)]
#[allow(dead_code)] // Constructed via serde in the manual create_session handler (reached via tool_box macro dispatch)
pub struct CreateSessionParams {
    pub program: Option<PathBuf>,
    pub nh: Option<bool>,
    pub nx: Option<bool>,
    pub quiet: Option<bool>,
    pub cd: Option<PathBuf>,
    pub bps: Option<u32>,
    pub symbol_file: Option<PathBuf>,
    pub core_file: Option<PathBuf>,
    pub proc_id: Option<u32>,
    pub command: Option<PathBuf>,
    pub source_dir: Option<PathBuf>,
    pub args: Option<Vec<OsString>>,
    pub tty: Option<PathBuf>,
    pub gdb_path: Option<PathBuf>,
}

use crate::gdb::GDBManager;

pub static GDB_MANAGER: LazyLock<Arc<GDBManager>> =
    LazyLock::new(|| Arc::new(GDBManager::default()));

pub fn init_gdb_manager() {
    LazyLock::force(&GDB_MANAGER);
}

/// GdbServer is the rmcp ServerHandler for the GDB MCP tools.
/// (Notification forwarding via per-session forwarder_handle - P1-1)
/// LoggingMessageNotification (using the Peer from the request context).
#[derive(Debug, Clone, Default)]
pub struct GdbServer;

#[tool(tool_box)]
impl GdbServer {
    #[allow(dead_code)] // Reached via generated call_tool dispatch from the tool_box macro (needs raw RequestContext for peer + notification wiring)
    async fn create_session(
        &self,
        args: serde_json::Map<String, Value>,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let params: CreateSessionParams = serde_json::from_value(serde_json::Value::Object(args))
            .unwrap_or_default();

        let session = GDB_MANAGER
            .create_session(
                params.program, params.nh, params.nx, params.quiet, params.cd,
                params.bps, params.symbol_file, params.core_file, params.proc_id,
                params.command, params.source_dir, params.args, params.tty, params.gdb_path,
            )
            .await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;

        // Register this MCP connection's Peer for async notifications on the new session (P1-1).
        // Future OutOfBandRecord (stopped, breakpoints, etc.) will be turned into
        // LoggingMessageNotification and pushed to the client via the Peer.
        let (tx, mut rx) = mpsc::unbounded_channel::<OutOfBandRecord>();
        let _ = GDB_MANAGER.register_notification(&session, tx).await;

        let peer = context.peer.clone();
        let session_for_status = session.clone();
        let forwarder = tokio::spawn(async move {
            while let Some(record) = rx.recv().await {
                if let OutOfBandRecord::AsyncRecord { class, results, .. } = &record {
                    // Cheap win: keep GDBSessionStatus in sync with real GDB async events
                    // so that get_session / polling clients see correct state after
                    // breakpoints, signals, etc.
                    match class {
                        AsyncClass::Stopped => {
                            GDB_MANAGER.mark_session_stopped(&session_for_status).await;
                        }
                        AsyncClass::Running => {
                            GDB_MANAGER.mark_session_running(&session_for_status).await;
                        }
                        _ => {}
                    }

                    let data = serde_json::json!({
                        "type": "async",
                        "class": format!("{:?}", class),
                        "results": results
                    });
                    let param = LoggingMessageNotificationParam {
                        level: rmcp::model::LoggingLevel::Info,
                        data,
                        logger: Some("gdb".into()),
                    };
                    if peer.notify_logging_message(param).await.is_err() {
                        break;
                    }
                }
            }
        });

        // Store the forwarder JoinHandle inside the session so it is properly owned (P1-1)
        let _ = GDB_MANAGER.attach_notification_forwarder(&session, forwarder).await;

        Ok(CallToolResult::success(vec![Content::text(format!("Created GDB session: {}", session))]))
    }

    /// Get detailed status and information for one specific debug session.
    #[tool(description = "Returns the current status of a GDB session (Created / Running / Stopped), creation time, and any other metadata. Use this to poll after receiving a LoggingMessageNotification about a stop/breakpoint.")]
    pub(crate) async fn get_session(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let s = GDB_MANAGER
            .get_session(&params.0.session_id)
            .await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(s)
    }

    /// Phase 3 pilot: close_session using #[tool] + generated schema.
    #[tool(description = "Terminate the GDB process for this session, remove all breakpoints, and free resources. After calling this, the session_id is no longer valid.")]
    pub(crate) async fn close_session(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        GDB_MANAGER.close_session(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text("Session closed".to_string())]))
    }

    /// Phase 3 pilot: get_breakpoints using #[tool] + generated schema.
    #[tool(description = "Return the full list of breakpoints (and watchpoints) currently installed in the target, including their numbers, locations, and hit counts.")]
    pub(crate) async fn get_breakpoints(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let bps = GDB_MANAGER.get_breakpoints(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(bps)
    }

    /// Phase 3 pilot: get_stack_frames using #[tool].
    #[tool(description = "Return the call stack (backtrace). Each frame includes function name, source location, and frame number. Frame 0 is the current instruction pointer.")]
    pub(crate) async fn get_stack_frames(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let frames = GDB_MANAGER.get_stack_frames(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(frames)
    }

    /// Get current register values (with names attached).
    /// When reg_list is omitted, returns the full register file.
    #[tool(description = "Returns the current values of CPU registers. Each entry includes the register number, hex value, and (when available) its name. Use this after a stop/breakpoint to inspect machine state. Omit reg_list for all registers.")]
    pub(crate) async fn get_registers(
        &self,
        #[tool(aggr)] params: Parameters<GetRegistersParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let reg_list = params.0.reg_list.clone();
        let regs = GDB_MANAGER.get_registers(&params.0.session_id, reg_list).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(regs)
    }

    /// Get register names (lightweight).
    /// When no reg_list is provided, automatically returns only the meaningful (non-empty) names.
    #[tool(description = "Returns the list of register names known to the debug target. When reg_list is omitted, the server automatically filters out empty/placeholder names and returns only the registers that have real names on this architecture. This is usually the best choice for an initial register overview. Use a specific reg_list when you only care about a few registers (e.g. [0,1,2,16] for rax/rbx/rcx/rip on x86-64).")]
    pub(crate) async fn get_register_names(
        &self,
        #[tool(aggr)] params: Parameters<GetRegisterNamesParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let reg_list = params.0.reg_list.clone();
        let names = GDB_MANAGER.get_register_names(&params.0.session_id, reg_list).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(names)
    }

    /// Phase 3: get_local_variables using #[tool].
    #[tool(description = "Inspect local variables and arguments visible in the selected stack frame. Omit frame_id to use the current frame. Very useful right after hitting a breakpoint.")]
    pub(crate) async fn get_local_variables(
        &self,
        #[tool(aggr)] params: Parameters<FrameParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let frame_id = params.0.frame_id.map(|n| n as usize);
        let vars = GDB_MANAGER.get_local_variables(&params.0.session_id, frame_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(vars)
    }

    /// Phase 3: get_all_sessions (no params) using #[tool].
    #[tool(description = "List all currently active GDB sessions.")]
    pub(crate) async fn get_all_sessions(&self) -> Result<CallToolResult, rmcp::Error> {
        let sessions = GDB_MANAGER.get_all_sessions().await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(sessions)
    }

    /// Phase 3: set_breakpoint using #[tool].
    #[tool(description = "Set a breakpoint at a specific file and line in the target.")]
    pub(crate) async fn set_breakpoint(
        &self,
        #[tool(aggr)] params: Parameters<SetBreakpointParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        if params.0.session_id.is_empty() || params.0.file.is_empty() || params.0.line == 0 {
            return Ok(CallToolResult::error(vec![Content::text("Missing required parameters: session_id, file, line".to_string())]));
        }
        let bp = GDB_MANAGER.set_breakpoint(
            &params.0.session_id,
            &PathBuf::from(&params.0.file),
            params.0.line as usize,
        ).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(bp)
    }

    /// Phase 3: delete_breakpoint using #[tool].
    #[tool(description = "Delete one or more breakpoints by number in the session.")]
    pub(crate) async fn delete_breakpoint(
        &self,
        #[tool(aggr)] params: Parameters<DeleteBreakpointsParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        GDB_MANAGER.delete_breakpoint(&params.0.session_id, params.0.breakpoints).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text("Breakpoints deleted".to_string())]))
    }

    /// Phase 3: read_memory using #[tool].
    #[tool(description = "Read raw memory bytes from the target at the given address.")]
    pub(crate) async fn read_memory(
        &self,
        #[tool(aggr)] params: Parameters<ReadMemoryParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let offset = params.0.offset.map(|n| n as isize);
        let mem = GDB_MANAGER.read_memory(
            &params.0.session_id,
            offset,
            params.0.address,
            params.0.count as usize,
        ).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        to_json_result(mem)
    }

    // === Execution tools now as individual #[tool] methods (completes the Phase 3 cutover) ===

    #[tool(description = "Start or continue execution from the current program counter. The target will run until it hits a breakpoint, watchpoint, signal, or exits. You will receive an async LoggingMessageNotification when it stops.")]
    async fn start_debugging(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let ret = GDB_MANAGER.start_debugging(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text(ret)]))
    }

    #[tool(description = "Send an interrupt (equivalent to Ctrl-C) to pause a running target. After this, the session status should become Stopped and you can inspect registers/stack.")]
    async fn stop_debugging(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let ret = GDB_MANAGER.stop_debugging(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text(ret)]))
    }

    #[tool(description = "Continue execution from the current location until the next breakpoint, watchpoint, or signal is hit. Does not step into function calls.")]
    pub(crate) async fn continue_execution(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let ret = GDB_MANAGER.continue_execution(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text(ret)]))
    }

    #[tool(description = "Single-step one source line or instruction, stepping *into* any function calls. After the step completes you will usually receive a Stopped notification.")]
    pub(crate) async fn step_execution(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let ret = GDB_MANAGER.step_execution(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text(ret)]))
    }

    #[tool(description = "Single-step one source line or instruction, stepping *over* function calls (they are executed but you do not descend into them).")]
    async fn next_execution(
        &self,
        #[tool(aggr)] params: Parameters<SessionIdParams>,
    ) -> Result<CallToolResult, rmcp::Error> {
        let ret = GDB_MANAGER.next_execution(&params.0.session_id).await
            .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
        Ok(CallToolResult::success(vec![Content::text(ret)]))
    }

}

impl ServerHandler for GdbServer {
    fn get_info(&self) -> ServerInfo {
        ServerInfo {
            server_info: rmcp::model::Implementation {
                name: "mcp-server-gdb".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
            },
            capabilities: ServerCapabilities {
                tools: Some(rmcp::model::ToolsCapability { list_changed: Some(false) }),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    // Phase 3 cutover: list_tools + call_tool are now generated from all #[tool] methods
    // via the tool_box populated by #[tool(tool_box)] on impl GdbServer.
    rmcp::tool_box!(@derive);
}

#[inline]
fn to_json_result<T: Serialize>(value: T) -> Result<CallToolResult, rmcp::Error> {
    let json = serde_json::to_string(&value)
        .map_err(|e| rmcp::Error::internal_error(e.to_string(), None))?;
    Ok(CallToolResult::success(vec![Content::text(json)]))
}
