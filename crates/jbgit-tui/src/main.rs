use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use crossterm::event::EventStream;
use futures::StreamExt;
use jbgit_engine::EngineBackend;
use jbgit_engine::askpass::{
    AskpassRequest, AskpassResponder, AskpassServer, ChannelResponder, FixedResponder,
};
use jbgit_tui::cli_path;
use jbgit_tui::graph::GraphicsCapabilities;
use jbgit_tui::terminal::TerminalGuard;
use jbgit_tui::{
    Action, MAX_COALESCE_EVENTS, ProdHost, RepoSession, SessionInput, TuiSession, TurnReport,
    UiAsyncEvent, collapse_ready_resizes, init_engine_and_session, poll_stream_ready, recv_engine,
    spawn_wezterm_cell_probe,
};

#[derive(Debug, PartialEq, Eq)]
enum CliCommand {
    Help,
    Version,
    Update { check_only: bool },
    InitConfig,
    UpdateConfig,
    OpenRepo(PathBuf),
}

fn parse_update_args(rest: &[String]) -> std::result::Result<CliCommand, String> {
    match rest {
        [] => Ok(CliCommand::Update { check_only: false }),
        [flag] if flag == "--check" || flag == "-c" => Ok(CliCommand::Update { check_only: true }),
        [extra, ..] => Err(format!("unexpected argument '{extra}' for update")),
    }
}

fn classify_cli_args(args: &[String]) -> std::result::Result<CliCommand, String> {
    let Some((arg, rest)) = args.split_first() else {
        return Ok(CliCommand::OpenRepo(PathBuf::from(".")));
    };
    let ensure_no_extra = |expected_cmd: &str| -> std::result::Result<(), String> {
        if let Some(extra) = rest.first() {
            return Err(format!("unexpected argument '{extra}' for {expected_cmd}"));
        }
        Ok(())
    };
    match arg.as_str() {
        "-h" | "--help" => {
            ensure_no_extra("--help")?;
            Ok(CliCommand::Help)
        }
        "-v" | "-V" | "--version" => {
            ensure_no_extra("--version")?;
            Ok(CliCommand::Version)
        }
        "version" if !std::path::Path::new("version").exists() => {
            ensure_no_extra("version")?;
            Ok(CliCommand::Version)
        }
        "--update" => parse_update_args(rest),
        "update" if !std::path::Path::new("update").exists() => parse_update_args(rest),
        "--init-config" => {
            ensure_no_extra("--init-config")?;
            Ok(CliCommand::InitConfig)
        }
        "--update-config" => {
            ensure_no_extra("--update-config")?;
            Ok(CliCommand::UpdateConfig)
        }
        other if other.starts_with('-') => Err(format!("unknown option '{other}'")),
        other => {
            if let Some(extra) = rest.first() {
                return Err(format!("unexpected argument '{extra}'"));
            }
            Ok(CliCommand::OpenRepo(PathBuf::from(other)))
        }
    }
}

fn parse_cli_args() -> std::result::Result<Option<PathBuf>, i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = match classify_cli_args(&args) {
        Ok(cmd) => cmd,
        Err(err) => {
            let cli_i18n = jbgit_tui::i18n::I18n::load_for_cli();
            eprintln!("{}", cli_i18n.t_fmt("cli.invalid_args", &[("err", &err)]));
            return Err(2);
        }
    };
    match cmd {
        CliCommand::OpenRepo(path) => Ok(Some(path)),
        CliCommand::Version => {
            println!("{}", jbgit_tui::self_update::format_version_info());
            Ok(None)
        }
        CliCommand::Help => {
            let cli_i18n = jbgit_tui::i18n::I18n::load_for_cli();
            for k in [
                "cli.tagline",
                "cli.usage",
                "",
                "cli.options",
                "cli.opt_help",
                "cli.opt_version",
                "cli.opt_update",
                "cli.opt_init_config",
                "cli.opt_update_config",
            ] {
                if k.is_empty() {
                    println!();
                } else {
                    println!("{}", cli_i18n.t(k));
                }
            }
            Ok(None)
        }
        CliCommand::Update { check_only } => {
            let cli_i18n = jbgit_tui::i18n::I18n::load_for_cli();
            if let Err(e) = jbgit_tui::self_update::run_update(check_only, &cli_i18n) {
                eprintln!(
                    "{}",
                    cli_i18n.t_fmt("cli.update_err", &[("err", &e.to_string())])
                );
                return Err(1);
            }
            Ok(None)
        }
        CliCommand::InitConfig => {
            let cli_i18n = jbgit_tui::i18n::I18n::load_for_cli();
            match jbgit_tui::config::AppConfig::init_config_detailed(None, false) {
                Ok((dir, files)) => {
                    for (name, created) in files {
                        let path_s = cli_path(&dir.join(name));
                        let key = if created {
                            "cli.init_file_generated"
                        } else {
                            "cli.init_file_skipped"
                        };
                        println!("{}", cli_i18n.t_fmt(key, &[("path", &path_s)]));
                    }
                    println!(
                        "{}",
                        cli_i18n.t_fmt("cli.init_ok", &[("dir", &cli_path(&dir))])
                    );
                    Ok(None)
                }
                Err(e) => {
                    eprintln!(
                        "{}",
                        cli_i18n.t_fmt("cli.init_err", &[("err", &e.to_string())])
                    );
                    Err(1)
                }
            }
        }
        CliCommand::UpdateConfig => run_update_config(),
    }
}

fn run_update_config() -> std::result::Result<Option<PathBuf>, i32> {
    let cli_i18n = jbgit_tui::i18n::I18n::load_for_cli();
    let report = jbgit_tui::config::AppConfig::update_config_detailed(None);
    if report.existing_count() == 0 {
        println!(
            "{}",
            cli_i18n.t_fmt(
                "cli.update_config_none_found",
                &[("dir", &cli_path(&report.dir))]
            )
        );
        return Ok(None);
    }
    for entry in &report.entries {
        let path_s = cli_path(&entry.path);
        match &entry.status {
            jbgit_tui::config::ConfigFileUpdateStatus::Updated {
                added_fields,
                backup_path,
            } => {
                let added_s = added_fields.to_string();
                let backup_s = cli_path(backup_path);
                println!(
                    "{}",
                    cli_i18n.t_fmt(
                        "cli.update_config_updated",
                        &[
                            ("path", &path_s),
                            ("added", &added_s),
                            ("backup", &backup_s),
                        ],
                    )
                );
            }
            jbgit_tui::config::ConfigFileUpdateStatus::UpToDate => {
                println!(
                    "{}",
                    cli_i18n.t_fmt("cli.update_config_up_to_date", &[("path", &path_s)])
                );
            }
            jbgit_tui::config::ConfigFileUpdateStatus::SkippedInvalid { error } => {
                eprintln!(
                    "{}",
                    cli_i18n.t_fmt(
                        "cli.update_config_skipped_invalid",
                        &[("path", &path_s), ("err", error)],
                    )
                );
            }
            jbgit_tui::config::ConfigFileUpdateStatus::SkippedIoError { error } => {
                eprintln!(
                    "{}",
                    cli_i18n.t_fmt(
                        "cli.update_config_skipped_io",
                        &[("path", &path_s), ("err", error)],
                    )
                );
            }
            jbgit_tui::config::ConfigFileUpdateStatus::Missing => {}
        }
    }
    let updated_s = report.updated_count().to_string();
    let up_to_date_s = report.up_to_date_count().to_string();
    let skipped_s = report.skipped_count().to_string();
    println!(
        "{}",
        cli_i18n.t_fmt(
            "cli.update_config_ok",
            &[
                ("dir", &cli_path(&report.dir)),
                ("updated", &updated_s),
                ("up_to_date", &up_to_date_s),
                ("skipped", &skipped_s),
            ],
        )
    );
    if report.has_errors() {
        Err(1)
    } else {
        Ok(None)
    }
}

/// `GIT_ASKPASS` / `SSH_ASKPASS` helper mode: `jbgit <prompt>` when launched
/// by git / ssh with the session variables set, or the explicit (hidden)
/// `jbgit askpass <prompt>`. Never listed in `--help`.
fn askpass_client_mode() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("askpass") {
        return Some(jbgit_engine::askpass::run_client(&args[1..].join(" ")));
    }
    jbgit_engine::askpass::client_invocation(&args).map(jbgit_engine::askpass::run_client)
}

/// Starts this session's credential bridge. `JBGIT_ASKPASS_RESPONDER=cancel`
/// or `=value:<text>` swaps the dialog for a deterministic responder
/// (`jbgit-pilot` sandboxes / scripted QA).
fn start_askpass(ui_tx: tokio::sync::mpsc::UnboundedSender<SessionInput>) -> Option<AskpassServer> {
    let responder: Arc<dyn AskpassResponder> =
        match std::env::var("JBGIT_ASKPASS_RESPONDER").ok().as_deref() {
            Some("cancel") => Arc::new(FixedResponder::cancelling()),
            Some(v) if v.starts_with("value:") => {
                Arc::new(FixedResponder::answering(&v["value:".len()..]))
            }
            _ => {
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<AskpassRequest>();
                tokio::spawn(async move {
                    while let Some(req) = rx.recv().await {
                        // Not generation-stamped: a prompt belongs to a live
                        // git process and is answered whatever repository is bound.
                        if let Err(e) =
                            ui_tx.send(SessionInput::UiAsync(UiAsyncEvent::Askpass(req)))
                            && let SessionInput::UiAsync(UiAsyncEvent::Askpass(req)) = e.0
                        {
                            req.respond(None);
                        }
                    }
                });
                Arc::new(ChannelResponder::new(tx))
            }
        };
    AskpassServer::start(responder).ok()
}

fn spawn_graphics_caps_probe(tx: tokio::sync::mpsc::UnboundedSender<GraphicsCapabilities>) {
    tokio::task::spawn_blocking(move || {
        let caps = GraphicsCapabilities::detect();
        let _ = tx.send(caps);
    });
}

/// In-process repository switch (Spec 12 Issue 09): validate the target,
/// unbind the current repository (cancel slots, flush the draft, stop the
/// engine waiting ≤ 5 s for writes, release graphics), bind the new one and
/// load it. A target that is not a repository leaves the session untouched.
async fn switch_repository(
    session: &mut TuiSession,
    repo: &mut RepoSession,
    host: &mut ProdHost,
    active_clone_task: &mut Option<tokio::task::JoinHandle<()>>,
    target: &std::path::Path,
) {
    let target_buf = target.to_path_buf();
    let loc = match tokio::task::spawn_blocking(move || RepoSession::discover(&target_buf)).await {
        Ok(Ok(loc)) => loc,
        Ok(Err(e)) => {
            session.report_repo_switch_failure(target, &e);
            return;
        }
        Err(e) => {
            session.report_repo_switch_failure(target, &e.to_string());
            return;
        }
    };
    if repo.handle.is_some() && jbgit_core::same_path(&loc.workdir, &session.current_workdir()) {
        session.report_repo_already_open(target);
        return;
    }
    if !session.flush_branch_settings().await {
        session.report_branch_settings_switch_timeout();
        return;
    }
    if let Some(handle) = active_clone_task.take() {
        handle.abort();
    }
    let recent_repos = session.recent_repos_clone();
    let release = session.prepare_unbind();
    if !release.is_empty() {
        let _ = std::io::stdout().write_all(&release);
    }
    let old = std::mem::replace(repo, RepoSession::detached());
    let writes_finished = old.unbind().await;
    let askpass = start_askpass(host.ui_async_tx.clone());
    let (next_repo, next_state) = match tokio::task::spawn_blocking(move || {
        RepoSession::bind_location_with_recent(loc, askpass, recent_repos)
    })
    .await
    {
        Ok(bound) => bound,
        Err(e) => {
            session.report_repo_switch_failure(target, &e.to_string());
            return;
        }
    };
    *repo = next_repo;
    session.rebind(next_state, writes_finished);
    repo.generation = session.generation();
    if repo.handle.is_some() {
        session.step_turn(
            [SessionInput::Action(Action::RefreshAll)],
            Instant::now(),
            repo.backend(),
            host,
        );
    }
}

fn main() -> Result<()> {
    if let Some(code) = askpass_client_mode() {
        std::process::exit(code);
    }
    jbgit_tui::self_update::cleanup_stale_old_exe();
    let target_path = match parse_cli_args() {
        Ok(Some(path)) => path,
        Ok(None) => return Ok(()),
        Err(code) => std::process::exit(code),
    };

    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run_tui(target_path))
}

async fn run_tui(target_path: PathBuf) -> Result<()> {
    let (ui_async_tx, mut ui_async_rx) = tokio::sync::mpsc::unbounded_channel::<SessionInput>();
    let askpass_server = start_askpass(ui_async_tx.clone());
    let (mut repo, mut session) = init_engine_and_session(target_path, askpass_server);
    repo.generation = session.generation();
    tokio::task::spawn_blocking(jbgit_tui::syntax::warmup_syntax_assets);

    let mut terminal = TerminalGuard::enter()?;
    let startup_events = terminal.take_startup_events();
    let mut host = ProdHost::new(Some(terminal), ui_async_tx);
    if repo.handle.is_some() {
        session.step_turn(
            [SessionInput::Action(Action::RefreshAll)],
            Instant::now(),
            repo.backend(),
            &mut host,
        );
    }

    let mut event_stream =
        futures::stream::iter(startup_events.into_iter().map(Ok)).chain(EventStream::new());
    let initial_caps = if std::env::var_os("TMUX").is_some() {
        tokio::task::spawn_blocking(GraphicsCapabilities::detect)
            .await
            .unwrap_or_default()
    } else {
        GraphicsCapabilities::detect()
    };
    session.set_graphics_capabilities(initial_caps);
    let (cell_px_tx, mut cell_px_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mut probe_in_flight, mut probe_pending) = (false, false);
    if initial_caps.needs_async_wezterm_probe() {
        probe_in_flight = true;
        spawn_wezterm_cell_probe(cell_px_tx.clone());
    }
    let (gfx_probe_tx, mut gfx_probe_rx) = tokio::sync::mpsc::unbounded_channel();
    let (mut gfx_probe_in_flight, mut gfx_probe_pending) = (false, false);

    let mut active_clone_task: Option<tokio::task::JoinHandle<()>> = None;
    // First terminal item after a collapsed resize run; delivered next turn,
    // after the redraw at the new size.
    let mut carried_terminal = None;
    while !session.should_quit() {
        let engine_ref = repo.handle.as_ref().map(|h| h as &dyn EngineBackend);
        let generation = repo.generation;
        if session.needs_redraw()
            && let Some(guard) = host.term_guard.as_mut()
        {
            guard.terminal_mut().draw(|frame| session.render(frame))?;
            let _ = session.write_graphics_emission(&mut std::io::stdout());
        }

        let pointer_deadline = host
            .term_guard
            .as_ref()
            .and_then(TerminalGuard::pointer_deadline);
        let pointer_sleep = async {
            match pointer_deadline {
                Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                None => std::future::pending::<()>().await,
            }
        };
        let debounce_sleep = async {
            match session.next_deadline() {
                Some(at) => tokio::time::sleep_until(tokio::time::Instant::from_std(at)).await,
                None => std::future::pending::<()>().await,
            }
        };
        let spinner_sleep = async {
            if session.has_active_tasks() {
                tokio::time::sleep(Duration::from_millis(100)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        let probe_sleep = async {
            match host.cell_px_probe_deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };
        let gfx_probe_sleep = async {
            match host.graphics_probe_deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending::<()>().await,
            }
        };

        let mut batch_effects = Vec::new();
        let mut report = TurnReport::default();
        let mut allow_coalesce = false;

        if let Some(item) = carried_terminal.take() {
            // Release the timers' borrows of `session` / `host`.
            drop((debounce_sleep, spinner_sleep, probe_sleep, gfx_probe_sleep));
            match item {
                Some(Ok(ev)) => {
                    allow_coalesce = !session.ingest_into_batch(
                        SessionInput::Terminal(ev),
                        Instant::now(),
                        &mut batch_effects,
                        &mut host,
                        &mut report,
                    )
                }
                Some(Err(_)) | None => session.set_should_quit(true),
            }
        } else {
            tokio::select! {
                maybe_term = event_stream.next() => match maybe_term {
                    Some(Ok(ev)) => {
                        let (ev, next) = collapse_ready_resizes(ev, &mut event_stream).await;
                        carried_terminal = next;
                        allow_coalesce = !session.ingest_into_batch(SessionInput::Terminal(ev), Instant::now(), &mut batch_effects, &mut host, &mut report);
                    }
                    Some(Err(_)) | None => session.set_should_quit(true),
                },
                maybe_engine = recv_engine(&mut repo.events) => match maybe_engine {
                    Some(ev) => allow_coalesce = !session.ingest_into_batch(SessionInput::EngineFrom(generation, ev), Instant::now(), &mut batch_effects, &mut host, &mut report),
                    None => repo.events = None,
                },
                Some(ui_input) = ui_async_rx.recv() => {
                    allow_coalesce = !session.ingest_into_batch(ui_input, Instant::now(), &mut batch_effects, &mut host, &mut report);
                }
                _ = pointer_sleep => {
                    session.ingest_into_batch(SessionInput::PollPointer, Instant::now(), &mut batch_effects, &mut host, &mut report);
                }
                _ = debounce_sleep => {
                    session.ingest_into_batch(SessionInput::FlushPendingDetails, Instant::now(), &mut batch_effects, &mut host, &mut report);
                }
                _ = spinner_sleep => {
                    session.ingest_into_batch(SessionInput::TickSpinner, Instant::now(), &mut batch_effects, &mut host, &mut report);
                }
                _ = probe_sleep => {
                    host.cell_px_probe_deadline = None;
                    if probe_in_flight { probe_pending = true; } else { probe_in_flight = true; spawn_wezterm_cell_probe(cell_px_tx.clone()); }
                }
                Some(maybe_cell_px) = cell_px_rx.recv() => {
                    probe_in_flight = false;
                    if let Some(cell_px) = maybe_cell_px { session.apply_wezterm_cell_px(cell_px); }
                    if std::mem::take(&mut probe_pending) && host.cell_px_probe_deadline.is_none() {
                        probe_in_flight = true;
                        spawn_wezterm_cell_probe(cell_px_tx.clone());
                    }
                }
                _ = gfx_probe_sleep => {
                    host.graphics_probe_deadline = None;
                    if gfx_probe_in_flight {
                        gfx_probe_pending = true;
                    } else {
                        gfx_probe_in_flight = true;
                        spawn_graphics_caps_probe(gfx_probe_tx.clone());
                    }
                }
                Some(mut caps) = gfx_probe_rx.recv() => {
                    gfx_probe_in_flight = false;
                    let prev_cell_px = session.state().log.graph_renderer().capabilities().cell_px;
                    if caps.needs_async_wezterm_probe() {
                        caps.cell_px = prev_cell_px;
                        host.cell_px_probe_deadline =
                            Some(tokio::time::Instant::now() + Duration::from_millis(100));
                    }
                    session.set_graphics_capabilities(caps);
                    if std::mem::take(&mut gfx_probe_pending) && host.graphics_probe_deadline.is_none() {
                        gfx_probe_in_flight = true;
                        spawn_graphics_caps_probe(gfx_probe_tx.clone());
                    }
                }
            }
        }

        if allow_coalesce {
            for _ in 1..MAX_COALESCE_EVENTS {
                let now = Instant::now();
                if let Some(maybe_term) = poll_stream_ready(&mut event_stream).await {
                    match maybe_term {
                        Some(Ok(ev)) => {
                            let (ev, next) = collapse_ready_resizes(ev, &mut event_stream).await;
                            carried_terminal = next;
                            if session.ingest_into_batch(
                                SessionInput::Terminal(ev),
                                now,
                                &mut batch_effects,
                                &mut host,
                                &mut report,
                            ) {
                                break;
                            } else {
                                continue;
                            }
                        }
                        Some(Err(_)) | None => {
                            session.set_should_quit(true);
                            break;
                        }
                    }
                }
                if let Some(rx) = repo.events.as_mut() {
                    match rx.try_recv() {
                        Ok(ev) => {
                            if session.ingest_into_batch(
                                SessionInput::EngineFrom(generation, ev),
                                now,
                                &mut batch_effects,
                                &mut host,
                                &mut report,
                            ) {
                                break;
                            } else {
                                continue;
                            }
                        }
                        Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                            repo.events = None
                        }
                        Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {}
                    }
                }
                match ui_async_rx.try_recv() {
                    Ok(ui_input) => {
                        if session.ingest_into_batch(
                            ui_input,
                            now,
                            &mut batch_effects,
                            &mut host,
                            &mut report,
                        ) {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }

        session.finish_batch(batch_effects, engine_ref, &mut host, &mut report);

        if let Some((task_id, init_dir)) = session.take_init_repo_task() {
            let dir_for_task = init_dir.clone();
            let git_exe = session
                .state()
                .config
                .jbgit
                .git
                .configured_executable()
                .map(str::to_string);
            let ui_tx = host.ui_async_tx.clone();
            let task_gen = session.generation();
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    jbgit_engine::init_repository_sync(&dir_for_task, git_exe.as_deref())
                })
                .await;
                let ev = match res {
                    Ok(Ok(loc)) => UiAsyncEvent::InitRepoFinished(loc.workdir),
                    Ok(Err(e)) => UiAsyncEvent::InitRepoFailed(e.to_string()),
                    Err(e) => UiAsyncEvent::InitRepoFailed(e.to_string()),
                };
                let _ = ui_tx.send(SessionInput::UiAsyncFrom(
                    task_gen,
                    UiAsyncEvent::TaskStamped {
                        task_id,
                        event: Box::new(ev),
                    },
                ));
            });
        }

        if session.take_clone_cancel_request()
            && let Some(handle) = active_clone_task.take()
        {
            handle.abort();
        }

        if let Some((task_id, clone_req)) = session.take_clone_repo_task() {
            if let Some(prev) = active_clone_task.take() {
                prev.abort();
            }
            let askpass_env = repo.askpass_env();
            let git_exe = session
                .state()
                .config
                .jbgit
                .git
                .configured_executable()
                .map(str::to_string);
            let ui_tx = host.ui_async_tx.clone();
            let task_gen = session.generation();
            active_clone_task = Some(tokio::spawn(async move {
                let ui_prog_tx = ui_tx.clone();
                let result = jbgit_engine::clone_repository_async(
                    clone_req,
                    git_exe.as_deref(),
                    askpass_env.as_ref(),
                    move |line| {
                        let _ = ui_prog_tx.send(SessionInput::UiAsyncFrom(
                            task_gen,
                            UiAsyncEvent::TaskStamped {
                                task_id,
                                event: Box::new(UiAsyncEvent::CloneProgress(line)),
                            },
                        ));
                    },
                )
                .await
                .map_err(|e| e.to_string());
                let _ = ui_tx.send(SessionInput::UiAsyncFrom(
                    task_gen,
                    UiAsyncEvent::TaskStamped {
                        task_id,
                        event: Box::new(UiAsyncEvent::CloneFinished(result)),
                    },
                ));
            }));
        }

        if let Some((task_id, wt_dir, setup_cmd)) = session.take_worktree_setup_task() {
            let ui_tx = host.ui_async_tx.clone();
            let task_gen = session.generation();
            tokio::spawn(async move {
                let mut cmd = if cfg!(windows) {
                    let mut c = tokio::process::Command::new("cmd");
                    c.args(["/C", &setup_cmd]);
                    c
                } else {
                    let mut c = tokio::process::Command::new("sh");
                    c.args(["-c", &setup_cmd]);
                    c
                };
                let result = match cmd
                    .current_dir(&wt_dir)
                    .stdin(std::process::Stdio::null())
                    .output()
                    .await
                {
                    Ok(out) if out.status.success() => Ok(()),
                    Ok(out) => {
                        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                        let detail = if !stderr.is_empty() {
                            stderr
                        } else if !stdout.is_empty() {
                            stdout
                        } else {
                            format!("exit status {}", out.status)
                        };
                        Err(detail)
                    }
                    Err(e) => Err(e.to_string()),
                };
                let _ = ui_tx.send(SessionInput::UiAsyncFrom(
                    task_gen,
                    UiAsyncEvent::TaskStamped {
                        task_id,
                        event: Box::new(UiAsyncEvent::WorktreeSetupFinished {
                            worktree: wt_dir,
                            command: setup_cmd,
                            result,
                        }),
                    },
                ));
            });
        }

        if let Some(target) = session.take_repo_switch_request() {
            switch_repository(
                &mut session,
                &mut repo,
                &mut host,
                &mut active_clone_task,
                &target,
            )
            .await;
        }
    }

    if let Some(handle) = active_clone_task.take() {
        handle.abort();
    }

    let _ = repo.unbind().await;
    let release = session.shutdown();
    if !release.is_empty() {
        let _ = std::io::stdout().write_all(&release);
    }
    drop(host.term_guard);
    // Restore the terminal even if the settings worker is stuck in disk IO.
    let _ = session.flush_branch_settings().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn test_classify_cli_args() {
        assert_eq!(
            classify_cli_args(&[]),
            Ok(CliCommand::OpenRepo(PathBuf::from(".")))
        );
        assert_eq!(classify_cli_args(&s(&["-h"])), Ok(CliCommand::Help));
        assert_eq!(classify_cli_args(&s(&["--help"])), Ok(CliCommand::Help));
        assert_eq!(classify_cli_args(&s(&["-v"])), Ok(CliCommand::Version));
        assert_eq!(classify_cli_args(&s(&["-V"])), Ok(CliCommand::Version));
        assert_eq!(
            classify_cli_args(&s(&["--version"])),
            Ok(CliCommand::Version)
        );
        assert_eq!(classify_cli_args(&s(&["version"])), Ok(CliCommand::Version));
        assert_eq!(
            classify_cli_args(&s(&["--update"])),
            Ok(CliCommand::Update { check_only: false })
        );
        assert_eq!(
            classify_cli_args(&s(&["--update", "--check"])),
            Ok(CliCommand::Update { check_only: true })
        );
        assert_eq!(
            classify_cli_args(&s(&["update", "-c"])),
            Ok(CliCommand::Update { check_only: true })
        );
        assert_eq!(
            classify_cli_args(&s(&["--init-config"])),
            Ok(CliCommand::InitConfig)
        );
        assert_eq!(
            classify_cli_args(&s(&["--update-config"])),
            Ok(CliCommand::UpdateConfig)
        );
        assert_eq!(
            classify_cli_args(&s(&["/tmp/my-repo"])),
            Ok(CliCommand::OpenRepo(PathBuf::from("/tmp/my-repo")))
        );

        assert!(classify_cli_args(&s(&["--update", "--help"])).is_err());
        assert!(classify_cli_args(&s(&["update", "--bogus"])).is_err());
        assert!(classify_cli_args(&s(&["--update", "-c", "extra"])).is_err());
        assert!(classify_cli_args(&s(&["--version", "extra"])).is_err());
        assert!(classify_cli_args(&s(&["--update-config", "extra"])).is_err());
        assert!(classify_cli_args(&s(&["--print-default-config"])).is_err());
        assert!(classify_cli_args(&s(&["/tmp/a", "/tmp/b"])).is_err());
    }
}
