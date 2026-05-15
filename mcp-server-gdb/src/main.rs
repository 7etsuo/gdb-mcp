mod config;
mod error;
mod gdb;
mod mi;
mod models;
mod tools;
mod ui;

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::io::IsTerminal;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use crossterm::event::EventStream;
use error::{AppError, AppResult};
use futures::StreamExt;
use gdb::GDBManager;
use rmcp::ServiceExt;
use models::{ASM, BT, MemoryMapping, MemoryType, ResolveSymbol, TrackedRegister};
use ratatui::Terminal;
use ratatui::crossterm::event::{DisableMouseCapture, Event, KeyCode, KeyEvent};
use ratatui::crossterm::execute;
use ratatui::crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::prelude::Backend;
use ratatui::widgets::ScrollbarState;

use tokio::sync::{Mutex, mpsc, oneshot};
use tracing::{debug, error, info};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use ui::hexdump::HEXDUMP_WIDTH;

#[derive(Copy, Clone, PartialEq, Eq, ValueEnum, Debug)]
enum TransportType {
    Stdio,
    Sse,
}

impl FromStr for TransportType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "stdio" => Ok(TransportType::Stdio),
            "sse" => Ok(TransportType::Sse),
            _ => Err(format!("Invalid transport type: {}", s)),
        }
    }
}

// (TRANSPORT static removed in Phase 1 - replaced by per-session notification_sinks + forwarder_handle)
fn resolve_home(path: &str) -> Option<PathBuf> {
    if path.starts_with("~/") {
        if let Ok(home) = env::var("HOME") {
            return Some(Path::new(&home).join(&path[2..]));
        }
        None
    } else {
        Some(PathBuf::from(path))
    }
}

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Args {
    /// log level
    #[arg(long, default_value = "info")]
    log_level: String,

    /// Transport type to use
    #[arg(
        value_enum,
        default_value_t = TransportType::Stdio,
        required_if_eq("enable_tui", "true"),
        value_parser = clap::builder::ValueParser::new(|s: &str| -> Result<TransportType, String> {
            let t = s.parse::<TransportType>()?;
            if t == TransportType::Stdio && std::env::args().any(|arg| arg == "--enable-tui") {
                Err("When TUI is enabled, transport must be SSE".to_string())
            } else {
                Ok(t)
            }
        }),
        help = "Transport type to use, can only use SSE when TUI is enabled, otherwise key events can be lost"
    )]
    transport: TransportType,

    /// Enable TUI
    #[arg(long)]
    enable_tui: bool,
}

#[derive(Copy, Clone, Default, PartialEq)]
#[allow(dead_code)]
enum Mode {
    #[default]
    All,
    OnlyRegister,
    OnlyStack,
    OnlyInstructions,
    OnlyOutput,
    OnlyMapping,
    OnlyHexdump,
}

impl Mode {
    pub fn next(&self) -> Self {
        match self {
            Mode::All => Mode::OnlyRegister,
            Mode::OnlyRegister => Mode::OnlyStack,
            Mode::OnlyStack => Mode::OnlyInstructions,
            Mode::OnlyInstructions => Mode::OnlyOutput,
            Mode::OnlyOutput => Mode::OnlyMapping,
            Mode::OnlyMapping => Mode::OnlyHexdump,
            Mode::OnlyHexdump => Mode::All,
        }
    }
}

/// An endian
#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum Endian {
    /// Little endian
    Little,
    /// Big endian
    Big,
}

#[derive(Default)]
#[allow(dead_code)]
pub struct MyScrollState {
    pub scroll: usize,
    pub state: ScrollbarState,
}

#[derive(Default)]
#[allow(dead_code, unused)]
struct App {
    gdb: GDBManager,
    /// -32 bit mode
    bit32: bool,
    /// Current filepath of .text
    filepath: Option<PathBuf>,
    /// Current endian
    endian: Option<Endian>,
    /// Current display mode
    mode: Mode,
    /// Memory map TUI
    memory_map: Option<Vec<MemoryMapping>>,
    memory_map_scroll: MyScrollState,
    /// Current $pc
    current_pc: u64, // TODO: replace with AtomicU64?
    /// All output from gdb
    output: Vec<String>,
    output_scroll: MyScrollState,
    /// Saved output such as (gdb) or > from gdb
    stream_output_prompt: String,
    /// Register TUI
    register_changed: Vec<u8>,
    registers: Vec<TrackedRegister>,
    /// Saved Stack
    stack: BTreeMap<u64, ResolveSymbol>,
    /// Saved ASM
    asm: Vec<ASM>,
    /// Hexdump
    hexdump: Option<(u64, Vec<u8>)>,
    hexdump_scroll: MyScrollState,
    /// Right side of status in TUI
    async_result: String,
    /// Left side of status in TUI
    status: String,
    bt: Vec<BT>,
    /// Exit the app
    _exit: bool,

    // --- Command input (TUI local GDB commands) ---
    current_input: String,
    /// Local session ID for the TUI's private GDBManager (separate from MCP sessions)
    local_session_id: Option<String>,
}

impl App {
    // Parse a "file filepath" command and save
    fn save_filepath(&mut self, val: &str) {
        let filepath: Vec<&str> = val.split_whitespace().collect();
        let filepath = resolve_home(filepath[1]).expect("Failed to resolve home directory");
        // debug!("filepath: {filepath:?}");
        self.filepath = Some(filepath);
    }

    pub async fn find_first_heap(&self) -> Option<MemoryMapping> {
        self.memory_map.as_ref()?.iter().find(|a| a.is_heap()).cloned()
    }

    pub async fn find_first_stack(&self) -> Option<MemoryMapping> {
        self.memory_map.as_ref()?.iter().find(|a| a.is_stack()).cloned()
    }

    pub fn classify_val(&self, val: u64, filepath: &Path) -> MemoryType {
        if val != 0 {
            // look through, add see if the value is part of the stack
            // trace!("{:02x?}", memory_map);
            if let Some(memory_map) = self.memory_map.as_ref() {
                for r in memory_map {
                    if r.contains(val) {
                        if r.is_stack() {
                            return MemoryType::Stack;
                        }
                        if r.is_heap() {
                            return MemoryType::Heap;
                        }
                        if r.is_path(filepath) || r.is_exec() {
                            // TODO(23): This could be expanded to all segments loaded in
                            // as executable
                            return MemoryType::Exec;
                        }
                    }
                }
            }
        }
        MemoryType::Unknown
    }

    /// Execute a command typed in the TUI against the *private* local GDBManager.
    /// This is intentionally separate from the global GDB_MANAGER used by MCP tools.
    pub async fn execute_command(&mut self, cmd: &str) {
        if let Some(ref sid) = self.local_session_id.clone() {
            let result = match cmd {
                "run" | "r" => self.gdb.start_debugging(sid).await.ok().map(|s| s.to_string()),
                "continue" | "c" => self.gdb.continue_execution(sid).await.ok().map(|s| s.to_string()),
                "step" | "s" => self.gdb.step_execution(sid).await.ok().map(|s| s.to_string()),
                "next" | "n" => self.gdb.next_execution(sid).await.ok().map(|s| s.to_string()),
                _ if cmd.starts_with("break ") || cmd.starts_with("b ") => {
                    let parts: Vec<&str> = cmd.split_whitespace().collect();
                    if parts.len() >= 2 {
                        if let Ok(line) = parts[1].parse::<usize>() {
                            if let Some(ref fp) = self.filepath {
                                let _ = self.gdb.set_breakpoint(sid, fp, line).await;
                            }
                        }
                    }
                    Some("Breakpoint set (or updated)".to_string())
                }
                _ => Some(format!("(command sent) {}", cmd)),
            };

            if let Some(res) = result {
                self.output.push(res);
            }
        } else if cmd.starts_with("file ") || cmd.starts_with("f ") {
            self.save_filepath(cmd);
            if let Some(path) = self.filepath.clone() {
                match self.gdb.create_session(Some(path.clone()), None, None, None, None, None, None, None, None, None, None, None, None, None).await {
                    Ok(sid) => {
                        self.local_session_id = Some(sid.clone());
                        self.output.push(format!("Loaded: {} (local session {})", path.display(), sid));
                    }
                    Err(e) => self.output.push(format!("Failed to load: {}", e)),
                }
            }
        } else {
            self.output.push("No local session. Use 'file <binary>' first.".to_string());
        }
    }

    fn set_mode_from_f_key(&mut self, f: u8) {
        self.mode = match f {
            1 => Mode::All,
            2 => Mode::OnlyRegister,
            3 => Mode::OnlyStack,
            4 => Mode::OnlyInstructions,
            5 => Mode::OnlyOutput,
            6 => Mode::OnlyMapping,
            7 => Mode::OnlyHexdump,
            _ => return,
        };
    }

    fn handle_quit(&mut self) -> bool {
        // Close any active local TUI session (P0-4) — uses the private GDBManager only
        if let Some(ref sid) = self.local_session_id.clone() {
            let _ = futures::executor::block_on(self.gdb.close_session(sid));
            self.local_session_id = None;
        }
        true
    }

    fn handle_scroll_key(&mut self, c: char) {
        match self.mode {
            Mode::OnlyOutput => {
                let len = self.output.len();
                match c {
                    'g' => {
                        self.output_scroll.scroll = 0;
                        self.output_scroll.state = self.output_scroll.state.position(0);
                    }
                    'G' => {
                        self.output_scroll.scroll = len;
                        self.output_scroll.state.last();
                    }
                    'j' => scroll_down(1, &mut self.output_scroll, len),
                    'k' => scroll_up(1, &mut self.output_scroll),
                    'J' => scroll_down(50, &mut self.output_scroll, len),
                    'K' => scroll_up(50, &mut self.output_scroll),
                    _ => {}
                }
            }
            Mode::OnlyMapping => {
                if let Some(memory) = self.memory_map.as_ref() {
                    let len = memory.len() / HEXDUMP_WIDTH;
                    match c {
                        'g' => {
                            self.memory_map_scroll.scroll = 0;
                            self.memory_map_scroll.state = self.memory_map_scroll.state.position(0);
                        }
                        'G' => {
                            self.memory_map_scroll.scroll = len;
                            self.memory_map_scroll.state.last();
                        }
                        'j' => scroll_down(1, &mut self.memory_map_scroll, len),
                        'k' => scroll_up(1, &mut self.memory_map_scroll),
                        'J' => scroll_down(50, &mut self.memory_map_scroll, len),
                        'K' => scroll_up(50, &mut self.memory_map_scroll),
                        _ => {}
                    }
                }
            }
            Mode::OnlyHexdump => {
                if let Some((_, data)) = self.hexdump.as_ref() {
                    let len = data.len() / HEXDUMP_WIDTH;
                    match c {
                        'g' => {
                            self.hexdump_scroll.scroll = 0;
                            self.hexdump_scroll.state = self.hexdump_scroll.state.position(0);
                        }
                        'G' => {
                            self.hexdump_scroll.scroll = len;
                            self.hexdump_scroll.state.last();
                        }
                        'j' => scroll_down(1, &mut self.hexdump_scroll, len),
                        'k' => scroll_up(1, &mut self.hexdump_scroll),
                        'J' => scroll_down(50, &mut self.hexdump_scroll, len),
                        'K' => scroll_up(50, &mut self.hexdump_scroll),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    async fn jump_to_heap(&mut self) {
        if let Some(ref sid) = self.local_session_id.clone() {
            if let Some(find_heap) = self.find_first_heap().await {
                // Use the TUI's private GDBManager + local session (not the global one)
                let _memory = self.gdb.read_memory(
                    sid,
                    Some(find_heap.start_address as isize),
                    "0".to_string(),
                    find_heap.size as usize,
                ).await.ok();

                // TODO: actually populate and display the hexdump from _memory
                self.hexdump_scroll.scroll = 0;
                self.hexdump_scroll.state = self.hexdump_scroll.state.position(0);
            }
        }
    }

    async fn jump_to_stack(&mut self) {
        if let Some(ref sid) = self.local_session_id.clone() {
            if let Some(find_stack) = self.find_first_stack().await {
                // Use the TUI's private GDBManager + local session (not the global one)
                let _memory = self.gdb.read_memory(
                    sid,
                    Some(find_stack.start_address as isize),
                    "0".to_string(),
                    find_stack.size as usize,
                ).await.ok();

                // TODO: actually populate and display the hexdump from _memory
                self.hexdump_scroll.scroll = 0;
                self.hexdump_scroll.state = self.hexdump_scroll.state.position(0);
            }
        }
    }

    /// Central key dispatch for the TUI event loop.
    /// Extracted from the god-function run_app to keep the event processor tiny.
    async fn handle_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Tab => self.mode = self.mode.next(),
            KeyCode::F(n) if (1..=7).contains(&n) => self.set_mode_from_f_key(n),
            KeyCode::Char(c) if matches!(c, 'g' | 'G' | 'j' | 'k' | 'J' | 'K') => {
                self.handle_scroll_key(c);
            }
            KeyCode::Char('H') if self.mode == Mode::OnlyHexdump => self.jump_to_heap().await,
            KeyCode::Char('T') if self.mode == Mode::OnlyHexdump => self.jump_to_stack().await,
            KeyCode::Char(c) => {
                self.current_input.push(c);
            }
            KeyCode::Backspace => {
                self.current_input.pop();
            }
            KeyCode::Enter => {
                let cmd = self.current_input.trim().to_string();
                self.current_input.clear();

                if !cmd.is_empty() {
                    self.output.push(format!("(gdb) {}", cmd));
                    self.execute_command(&cmd).await;
                }
            }
            _ => {}
        }
    }
}

#[tokio::main]
async fn main() -> AppResult<()> {
    dotenv::dotenv().ok();

    let args = Args::parse();

    let file_appender = RollingFileAppender::new(Rotation::DAILY, "logs", "mcp-gdb.log");
    let (non_blocking, _guard) = tracing_appender::non_blocking(file_appender);

    // Initialize logging
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            EnvFilter::try_new(&args.log_level).unwrap_or_else(|_| EnvFilter::new("info"))
        }))
        // needs to go to file due to stdio transport
        .with(tracing_subscriber::fmt::layer().with_writer(non_blocking))
        .init();

    // Get configuration
    let config = config::Config::default();
    debug!("config: {:?}", config);

    info!("Starting MCP GDB Server on port {}", config.server_port);

    let app = Arc::new(Mutex::new(Default::default()));

    // Add panic hook to always restore terminal when TUI is active
    if args.enable_tui {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic_info| {
            let _ = disable_raw_mode();
            let _ = execute!(std::io::stdout(), LeaveAlternateScreen, DisableMouseCapture);
            let _ = std::io::Write::flush(&mut std::io::stdout());
            default_hook(panic_info);
        }));
    }

    // Initialize terminal
    let mut ui_handle = if args.enable_tui {
        // Early check: TUI requires a real terminal
        if !std::io::stdout().is_terminal() {
            eprintln!("\nERROR: --enable-tui requires a real terminal (stdout is not a tty).");
            eprintln!("Please run `./tools/gdb-mcp --enable-tui` directly in a terminal/tmux pane,");
            eprintln!("not from inside the AI agent.");
            return Ok(());
        }

        enable_raw_mode()?;
        execute!(std::io::stdout(), EnterAlternateScreen)?;
        match ratatui::Terminal::new(ratatui::backend::CrosstermBackend::new(std::io::stdout())) {
            Ok(terminal) => {
                let terminal = Arc::new(Mutex::new(terminal));
                let (quit_sender, quit_receiver) = oneshot::channel();
                let app_clone = app.clone();
                let terminal_for_tui = terminal.clone();
                let tui_handle = tokio::spawn(async move {
                    if let Err(e) = run_app(terminal_for_tui, app_clone).await {
                        error!("failed to run app: {}", e);
                    } else {
                        quit_sender.send(()).unwrap();
                    }
                });
                Some((terminal, tui_handle, quit_receiver))
            }
            Err(e) => {
                eprintln!("\nERROR: Failed to initialize TUI: {}", e);
                eprintln!("The --enable-tui mode requires a real interactive terminal (tty).");
                eprintln!("You cannot launch it directly from the AI agent environment.");
                eprintln!("");
                eprintln!("Recommended usage:");
                eprintln!("  1. Open a real terminal / tmux pane / Kitty window.");
                eprintln!("  2. Run: ./tools/gdb-mcp --enable-tui");
                eprintln!("  3. The full ratatui TUI will take over that terminal.");
                eprintln!("  4. In parallel, Grok Build can connect to the MCP server on the SSE port (9090 by default).");
                eprintln!("");
                eprintln!("The AI will use the 'gdb-tui' MCP entry while you watch/control locally in the TUI.");
                return Ok(());
            }
        }
    } else {
        debug!("TUI disabled by command line argument");
        None
    };

    tools::init_gdb_manager();

    // New rmcp-based server (GdbServer)
    let server = tools::GdbServer::default();

    // Start the MCP server using the new rmcp transport
    match args.transport {
        TransportType::Stdio => {
            println!("Starting GDB MCP server (rmcp + stdio)...");
            if let Err(e) = server.serve(rmcp::transport::stdio()).await {
                error!("rmcp stdio server error: {}", e);
            }
        }
        TransportType::Sse => {
            let addr: std::net::SocketAddr = format!("{}:{}", config.server_ip, config.server_port)
                .parse()
                .expect("invalid bind address for SSE");

            println!("Starting GDB MCP server (rmcp + SSE on {})", addr);

            let sse_server = match rmcp::transport::sse_server::SseServer::serve(addr).await {
                Ok(s) => s,
                Err(e) => {
                    error!("Failed to start SSE server: {}", e);
                    // Best-effort terminal restoration (TUI may be partially initialized).
                    // We cannot safely await the quit_receiver here.
                    best_effort_restore_tui(ui_handle);
                    return Ok(());
                }
            };

            let ct = sse_server.with_service(|| tools::GdbServer::default());

            if args.enable_tui {
                // TUI + SSE case: properly await either Ctrl-C or the TUI 'q' signal (via the oneshot).
                // This removes the previous pending() hack so that pressing 'q' in the TUI is sufficient
                // to shut down the SSE server and restore the terminal.
                if let Some((terminal, tui_handle, mut quit_receiver)) = ui_handle.take() {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {
                            debug!("Ctrl-C received while TUI + SSE running");
                        }
                        _ = &mut quit_receiver => {
                            debug!("TUI quit ('q') received while TUI + SSE running");
                        }
                    }
                    ct.cancel();

                    // Restore terminal here (we took ownership of the handle for the select).
                    tui_handle.abort();
                    if let Err(e) = disable_raw_mode() {
                        error!("failed to disable raw mode: {}", e);
                    }
                    let mut t = terminal.lock().await;
                    if let Err(e) = execute!(t.backend_mut(), LeaveAlternateScreen, DisableMouseCapture) {
                        error!("failed to restore terminal: {}", e);
                    }
                    if let Err(e) = t.show_cursor() {
                        error!("failed to show cursor: {}", e);
                    }
                    debug!("TUI closed and terminal restored");
                } else {
                    ct.cancel();
                    tokio::signal::ctrl_c().await.ok();
                }
            } else {
                ct.cancel();
                tokio::signal::ctrl_c().await.ok();
            }
        }
    }

    // TUI shutdown + terminal restoration (extracted)
    shutdown_and_restore_tui(ui_handle).await;

    // Close all GDB sessions on exit
    if let Ok(sessions) = tools::GDB_MANAGER.get_all_sessions().await {
        for session in sessions {
            let _ = tools::GDB_MANAGER.close_session(&session.id).await;
        }
    }

    println!("GDB MCP server shut down.");
    Ok(())
}

fn scroll_down(n: usize, scroll: &mut MyScrollState, len: usize) {
    if scroll.scroll < len.saturating_sub(1) {
        scroll.scroll += n;
        scroll.state = scroll.state.position(scroll.scroll);
    }
}

fn scroll_up(n: usize, scroll: &mut MyScrollState) {
    if scroll.scroll > n {
        scroll.scroll -= n;
    } else {
        scroll.scroll = 0;
    }
    scroll.state = scroll.state.position(scroll.scroll);
}

/// Type alias for the TUI handle triple (terminal, task handle, quit oneshot receiver).
/// Makes the shutdown extraction and ui_handle handling much clearer.
type TuiShutdownHandle = (
    Arc<Mutex<ratatui::Terminal<ratatui::backend::CrosstermBackend<std::io::Stdout>>>>,
    tokio::task::JoinHandle<()>,
    tokio::sync::oneshot::Receiver<()>,
);

/// Extracted shutdown helper: waits for the TUI 'q' (via oneshot), aborts the draw task,
/// and restores the terminal to a sane state. Used on normal exit after the server loop.
/// For early startup failures we use `best_effort_restore_tui` instead (no receiver await).
async fn shutdown_and_restore_tui(ui_handle: Option<TuiShutdownHandle>) {
    if let Some((terminal, tui_handle, quit_receiver)) = ui_handle {
        // Wait for the TUI to signal quit (via 'q' key in handle_key / event loop)
        let _ = quit_receiver.await;
        tui_handle.abort();

        // Restore terminal
        if let Err(e) = disable_raw_mode() {
            error!("failed to disable raw mode: {}", e);
        }
        let mut t = terminal.lock().await;
        if let Err(e) = execute!(t.backend_mut(), LeaveAlternateScreen, DisableMouseCapture) {
            error!("failed to restore terminal: {}", e);
        }
        if let Err(e) = t.show_cursor() {
            error!("failed to show cursor: {}", e);
        }
        debug!("TUI closed and terminal restored");
    }
}

/// Best-effort terminal restoration used when we cannot (or should not) wait for the TUI
/// 'q' signal — for example, when the SSE server fails to start during initialization.
/// This removes the last inline duplication of the restore sequence.
fn best_effort_restore_tui(ui_handle: Option<TuiShutdownHandle>) {
    if let Some((terminal, tui_handle, _quit_receiver)) = ui_handle {
        tui_handle.abort();
        if let Err(e) = disable_raw_mode() {
            error!("failed to disable raw mode: {}", e);
        }
        // We have to block on the mutex here because we're in a sync error path.
        // In practice this is only hit on early startup failure, so contention is unlikely.
        let mut t = terminal.blocking_lock();
        if let Err(e) = execute!(t.backend_mut(), LeaveAlternateScreen, DisableMouseCapture) {
            error!("failed to restore terminal: {}", e);
        }
        if let Err(e) = t.show_cursor() {
            error!("failed to show cursor: {}", e);
        }
        debug!("TUI terminal restored (best effort)");
    }
}

async fn run_app<B: Backend + Send + 'static>(
    terminal: Arc<Mutex<Terminal<B>>>,
    app: Arc<Mutex<App>>,
) -> AppResult<()> {
    let app_clone1 = app.clone();
    let app_clone2 = app.clone();
    let mut reader = EventStream::new();
    let (tx, mut rx) = mpsc::channel(100);

    let event_loop = tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if let Event::Key(key) = event {
                debug!("key >>> {:?}", key);
                let mut app = app_clone1.lock().await;
                app.handle_key(key).await;
            }
        }
        // Channel closed (tx dropped by 'q' handler) → signal draw loop to exit
        let mut app = app_clone1.lock().await;
        app._exit = true;
        Ok::<(), AppError>(())
    });

    // Clone for the 'q' handler (before app_clone2 is moved into the draw_loop)
    let app_for_quit = app_clone2.clone();

    let draw_loop = tokio::task::spawn_blocking(move || {
        loop {
            {
                let mut terminal = terminal.blocking_lock();
                let mut app = app_clone2.blocking_lock();
                if app._exit {
                    break;
                }
                if let Err(e) = terminal.draw(|f| {
                    ui::ui(f, &mut app);
                }) {
                    error!("failed to draw: {}", e);
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    });

    // Event collection task
    while let Some(Ok(event)) = reader.next().await {
        debug!("event <<< {:?}", event);
        if let Event::Key(key) = event {
            if key.code == KeyCode::Char('q') {
                if app_for_quit.blocking_lock().handle_quit() {
                    drop(tx);
                    break;
                }
            }
            if let Err(e) = tx.send(event).await {
                error!("failed to send event: {}", e);
                break;
            }
        }
    }

    // Wait for processor to finish
    if let Err(e) = event_loop.await {
        error!("event processor error: {}", e);
    }

    // Wait for draw task to finish
    if let Err(e) = draw_loop.await {
        error!("failed to wait for draw task to finish: {}", e);
    }

    Ok(())
}

// Tools are now registered via the GdbServer struct using rmcp macros.
// (Old register_tools from mcp-core removed during rmcp migration)
