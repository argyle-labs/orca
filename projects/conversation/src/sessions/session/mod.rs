mod chat;
mod commands;
mod delegate;
mod ui;
pub mod util;

use crate::jobs::JobManager;
use crate::sessions::context::ProjectContext;
use crate::sessions::ledger::TokenLedger;
use crate::sessions::log::SessionLog;
use crate::sessions::tui::{self, TuiAction, TuiApp};
use ::model::tools::ToolRegistry;
use ::model::{
    Message, ModelBackend, OutputSink, build_backend, estimate_context_window, resolve_model,
    sink_write, sink_writeln, stdout_sink,
};
use anyhow::{Context, Result};
use colored::Colorize;
use contract::config::{Config, Model};
use crossterm::event::{Event, EventStream};
use futures_util::StreamExt;
use rustyline::DefaultEditor;
use tokio::sync::mpsc;

pub struct Session {
    pub(super) config: Config,
    pub(super) backend: Box<dyn ModelBackend>,
    pub(super) current_model: Model,
    pub(super) messages: Vec<Message>,
    pub(super) system_prompt: String,
    pub(super) active_agent: String,
    pub(super) ledger: TokenLedger,
    pub(super) tools: ToolRegistry,
    pub(super) project: Option<String>,
    pub(super) log: Option<SessionLog>,
    pub(super) context_window: usize,
    pub(super) narration: bool,
    pub(super) output: OutputSink,
    pub(super) jobs: JobManager,
}

impl Session {
    pub async fn new(config: Config, ctx: ProjectContext) -> Result<Self> {
        Self::new_with_output(config, ctx, stdout_sink()).await
    }

    pub async fn new_with_output(
        config: Config,
        ctx: ProjectContext,
        output: OutputSink,
    ) -> Result<Self> {
        Self::new_with_output_and_model(config, ctx, output, None).await
    }

    pub async fn new_with_output_and_model(
        config: Config,
        ctx: ProjectContext,
        output: OutputSink,
        forced_model: Option<Model>,
    ) -> Result<Self> {
        let project = ctx.project.clone();

        let model = match forced_model {
            Some(m) => m,
            None => resolve_model(&config, None).await?,
        };
        let context_window = estimate_context_window(&model);
        let backend = build_backend(&config, &model)?;

        let system_prompt = ctx.build_system_prompt_for_backend(&config, !backend.is_local());

        let log = SessionLog::new(project.as_deref(), &config.logs_dir()).ok();

        Ok(Self {
            system_prompt,
            active_agent: "orca".to_owned(),
            project,
            backend,
            current_model: model,
            messages: Vec::new(),
            ledger: TokenLedger::default(),
            tools: ToolRegistry::default(),
            context_window,
            log,
            narration: false,
            output,
            jobs: JobManager::new(),
            config,
        })
    }

    pub(super) fn out(&self, s: &str) {
        sink_writeln(&self.output, s);
    }

    pub(super) fn out_raw(&self, s: &str) {
        sink_write(&self.output, s);
    }

    pub(super) fn out_fmt(&self, s: impl std::fmt::Display) {
        sink_writeln(&self.output, &s.to_string());
    }

    pub fn set_output(&mut self, sink: OutputSink) {
        self.output = std::sync::Arc::clone(&sink);
        self.tools.output = sink;
    }

    pub const fn enable_tui_mode(&mut self) {
        self.tools.permissions.auto_approve = true;
    }

    pub fn set_agent(&mut self, agent: &str) {
        if let Some(prompt) = agents::resolve::load_agent_prompt(agent, &self.config) {
            self.system_prompt = prompt;
        }
        agent.clone_into(&mut self.active_agent);
    }

    pub async fn one_shot(&mut self, prompt: String) -> Result<()> {
        self.chat(prompt).await
    }

    pub async fn run(&mut self) -> Result<()> {
        let mut rl = DefaultEditor::new().context("failed to init readline")?;

        let history_path = util::history_file();
        if let Some(p) = &history_path {
            rl.load_history(p).ok();
        }

        self.print_banner();
        self.warn_phantom_processes();

        loop {
            for note in self.jobs.drain_notifications() {
                self.out(&note);
            }

            let emoji = util::agent_emoji(&self.active_agent, &self.config);
            let prompt = format!("{emoji} {} {} ", self.active_agent.cyan(), "›".dimmed());
            let turn = match rl.readline(&prompt) {
                Ok(line) => self.repl_line(&line, &mut rl).await,
                Err(rustyline::error::ReadlineError::Interrupted) => {
                    self.out(&"^C".dimmed().to_string());
                    Turn::Continue
                }
                Err(rustyline::error::ReadlineError::Eof) => {
                    self.out(&"\nbye.".dimmed().to_string());
                    Turn::Exit
                }
                Err(e) => {
                    self.out(&format!("readline error: {e}").red().to_string());
                    Turn::Exit
                }
            };
            if turn == Turn::Exit {
                if let Some(p) = &history_path {
                    rl.save_history(p).ok();
                }
                break;
            }
        }

        Ok(())
    }

    async fn repl_line(&mut self, line: &str, rl: &mut DefaultEditor) -> Turn {
        let input = line.trim().to_owned();
        if input.is_empty() {
            return Turn::Continue;
        }
        drop(rl.add_history_entry(&input));

        if matches!(input.as_str(), "exit" | "quit" | "q" | "bye") {
            self.out(&"bye.".dimmed().to_string());
            return Turn::Exit;
        }

        let result = match input.as_str() {
            "help" => {
                self.print_help();
                Ok(())
            }
            "clear" => {
                self.messages.clear();
                self.out(&"context cleared.".dimmed().to_string());
                Ok(())
            }
            _ if input.starts_with('/') => self.handle_command(&input).await,
            _ => self.chat(input).await,
        };

        match result {
            Err(e) if e.to_string() == "__exit__" => Turn::Exit,
            Err(e) => {
                self.out(&format!("error: {e}").red().to_string());
                Turn::Continue
            }
            Ok(()) => Turn::Continue,
        }
    }

    pub async fn run_tui(&mut self) -> Result<()> {
        let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
        self.set_output(tui::tui_sink(out_tx));
        self.enable_tui_mode();

        let mut terminal = tui::setup_terminal()?;
        let mut app = self.tui_app();
        let mut event_stream = EventStream::new();

        loop {
            terminal.draw(|f| tui::render(f, &app))?;

            while let Ok(chunk) = out_rx.try_recv() {
                app.append(&chunk);
            }

            for note in self.jobs.drain_notifications() {
                app.push_line(note);
            }

            if app.should_quit {
                break;
            }

            app.busy = false;

            tokio::select! {
                Some(Ok(event)) = event_stream.next() => {
                    let Event::Key(key) = event else {
                        continue;
                    };
                    let turn = match app.handle_key(key) {
                        TuiAction::Submit(input) => {
                            self.tui_submit(&mut app, &mut terminal, &mut out_rx, input).await?
                        }
                        TuiAction::Cancel => {
                            app.push_line("[cancelled]");
                            Turn::Continue
                        }
                        TuiAction::Quit => Turn::Exit,
                        TuiAction::None => Turn::Continue,
                    };
                    if turn == Turn::Exit {
                        break;
                    }
                }
                Some(chunk) = out_rx.recv() => {
                    app.append(&chunk);
                }
            }
        }

        tui::restore_terminal(&mut terminal);
        Ok(())
    }

    fn tui_app(&self) -> TuiApp {
        let emoji = util::agent_emoji(&self.active_agent, &self.config);
        let mut app = TuiApp::new(&format!("{emoji} {} ›", self.active_agent));
        app.push_line(format!(
            "{emoji} orca · {}",
            self.project.as_deref().unwrap_or("general"),
        ));
        app.push_line(format!(
            "@{} · {}:{}",
            self.active_agent,
            self.backend.name(),
            self.backend.model_id(),
        ));
        app.push_line("/help · Ctrl+C to quit · PageUp/Down to scroll");
        app.push_line("");
        app
    }

    async fn tui_submit(
        &mut self,
        app: &mut TuiApp,
        terminal: &mut tui::TuiTerminal,
        out_rx: &mut mpsc::UnboundedReceiver<String>,
        input: String,
    ) -> Result<Turn> {
        app.push_line(format!("› {input}"));

        if matches!(input.as_str(), "exit" | "quit" | "q" | "bye") {
            return Ok(Turn::Exit);
        }

        if input == "help" || input == "/help" || input == "/h" {
            self.print_help();
            while let Ok(chunk) = out_rx.try_recv() {
                app.append(&chunk);
            }
            return Ok(Turn::Continue);
        }

        app.busy = true;
        terminal.draw(|f| tui::render(f, app))?;

        let result = if input.starts_with('/') {
            self.handle_command(&input).await
        } else {
            self.chat(input).await
        };
        if let Err(e) = result {
            self.out(&format!("error: {e}"));
        }

        app.busy = false;

        while let Ok(chunk) = out_rx.try_recv() {
            app.append(&chunk);
        }
        Ok(Turn::Continue)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    Continue,
    Exit,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("current_model", &self.current_model)
            .field("active_agent", &self.active_agent)
            .field("project", &self.project)
            .field("messages", &self.messages.len())
            .field("context_window", &self.context_window)
            .field("narration", &self.narration)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
pub(crate) fn test_config(dir: &std::path::Path) -> Config {
    Config {
        lmstudio_url: "http://127.0.0.1:1".into(),
        ollama_url: "http://127.0.0.1:1".into(),
        default_model: Model::LMStudio {
            id: "test-model".into(),
            url: String::new(),
        },
        memory_root: dir.join("memory"),
        ..Config::under(dir)
    }
}

#[cfg(test)]
pub(crate) async fn test_session() -> (
    Session,
    std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    tempfile::TempDir,
) {
    colored::control::set_override(false);
    let tmp = tempfile::tempdir().unwrap();
    let config = test_config(tmp.path());
    let ctx = ProjectContext::default();
    let (sink, buf) = ::model::buffer_sink();
    let model = Model::LMStudio {
        id: "test-model".into(),
        url: String::new(),
    };
    let mut session = Session::new_with_output_and_model(config, ctx, sink, Some(model))
        .await
        .unwrap();
    session.log = None;
    (session, buf, tmp)
}

#[cfg(test)]
pub(crate) fn session_output(buf: &std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> String {
    String::from_utf8(buf.lock().unwrap().clone()).unwrap()
}

#[cfg(test)]
pub(crate) fn seed_agent_file(config: &Config, name: &str, contents: &str) {
    let conn = db::open(&config.db_path).unwrap();
    let mgr = namespace::NamespaceManager::from_config(config);
    let profile = mgr
        .create(&conn, contract::config::LOCAL_USER, "test-profile", None)
        .unwrap();
    mgr.set_active(&conn, contract::config::LOCAL_USER, &profile.id)
        .unwrap();
    drop(conn);
    let agents_dir = profile.agents_dir();
    std::fs::create_dir_all(&agents_dir).unwrap();
    std::fs::write(agents_dir.join(format!("{name}.md")), contents).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessions::context::ProjectContext;
    use ::model::buffer_sink;

    #[tokio::test]
    async fn forced_model_bypasses_discovery_and_sets_defaults() {
        let (s, _buf, _tmp) = test_session().await;
        assert!(matches!(s.current_model, Model::LMStudio { .. }));
        assert_eq!(s.active_agent, "orca");
        assert!(s.messages.is_empty());
        assert!(!s.narration);
        assert!(s.context_window > 0);
    }

    #[tokio::test]
    async fn new_with_output_resolves_default_model_without_network() {
        colored::control::set_override(false);
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(tmp.path());
        let ctx = ProjectContext::default();
        let (sink, _buf) = buffer_sink();
        let s = Session::new_with_output(config, ctx, sink).await.unwrap();
        assert!(matches!(
            s.current_model,
            Model::LMStudio { ref id, .. } if id == "test-model"
        ));
        assert_eq!(s.active_agent, "orca");
        assert!(s.context_window > 0);
    }

    #[tokio::test]
    async fn new_delegates_to_output_variant() {
        colored::control::set_override(false);
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(tmp.path());
        let ctx = ProjectContext::default();
        let s = Session::new(config, ctx).await.unwrap();
        assert!(matches!(s.current_model, Model::LMStudio { .. }));
        assert_eq!(s.active_agent, "orca");
        assert!(s.messages.is_empty());
    }

    #[tokio::test]
    async fn one_shot_pushes_user_message_and_surfaces_backend_error() {
        let (mut s, _buf, _tmp) = test_session().await;
        let err = s.one_shot("hello there".to_owned()).await;
        assert!(err.is_err(), "unreachable backend must surface an error");
        assert_eq!(
            s.messages.len(),
            1,
            "user turn recorded before backend call"
        );
        assert!(matches!(&s.messages[0], Message::User { .. }));
    }

    #[tokio::test]
    async fn out_appends_newline_out_raw_does_not() {
        let (s, buf, _tmp) = test_session().await;
        s.out("line-one");
        s.out_raw("raw-no-newline");
        let text = session_output(&buf);
        assert!(
            text.contains("line-one\n"),
            "out must append newline: {text:?}"
        );
        assert!(
            text.ends_with("raw-no-newline"),
            "out_raw must not append: {text:?}"
        );
    }

    #[tokio::test]
    async fn out_fmt_renders_display_with_newline() {
        let (s, buf, _tmp) = test_session().await;
        s.out_fmt(42);
        assert_eq!(session_output(&buf), "42\n");
    }

    #[tokio::test]
    async fn set_output_redirects_subsequent_writes() {
        let (mut s, first_buf, _tmp) = test_session().await;
        let (new_sink, new_buf) = buffer_sink();
        s.set_output(new_sink);

        s.out("after-redirect");
        assert!(session_output(&new_buf).contains("after-redirect"));
        assert!(!session_output(&first_buf).contains("after-redirect"));
        ::model::sink_writeln(&s.tools.output, "tool-line");
        assert!(session_output(&new_buf).contains("tool-line"));
    }

    #[tokio::test]
    async fn enable_tui_mode_sets_auto_approve() {
        let (mut s, _buf, _tmp) = test_session().await;
        assert!(!s.tools.permissions.auto_approve);
        s.enable_tui_mode();
        assert!(s.tools.permissions.auto_approve);
    }

    #[tokio::test]
    async fn run_prints_banner_then_exits_on_eof() {
        let (mut s, buf, _tmp) = test_session().await;
        let res = tokio::time::timeout(std::time::Duration::from_secs(5), s.run()).await;
        let ret = res.expect("run() must not hang on a non-interactive stdin");
        assert!(ret.is_ok(), "run() should exit cleanly on EOF: {ret:?}");
        let text = session_output(&buf);
        assert!(
            text.contains("orca") || text.contains("bye"),
            "run() must emit banner/exit output: {text:?}"
        );
    }

    #[tokio::test]
    async fn set_agent_updates_active_agent_name() {
        let (mut s, _buf, _tmp) = test_session().await;
        let before_prompt = s.system_prompt.clone();
        s.set_agent("wolf");
        assert_eq!(s.active_agent, "wolf");
        assert_eq!(
            s.system_prompt, before_prompt,
            "no roster → prompt unchanged"
        );
    }

    fn seed_agent(config: &Config, name: &str, body: &str) {
        seed_agent_file(config, name, &format!("---\n---\n{body}\n"));
    }

    #[tokio::test]
    async fn set_agent_swaps_system_prompt_when_roster_resolves() {
        let (mut s, _buf, _tmp) = test_session().await;
        seed_agent(&s.config, "wolf", "You are Wolf, the orchestrator.");
        let before = s.system_prompt.clone();
        s.set_agent("wolf");
        assert_eq!(s.active_agent, "wolf");
        assert_ne!(s.system_prompt, before, "resolved roster replaces prompt");
        assert!(
            s.system_prompt.contains("You are Wolf, the orchestrator."),
            "prompt body loaded from the agent file: {:?}",
            s.system_prompt
        );
    }
}
