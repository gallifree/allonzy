use allonzy::{
    capture_test,
    config::{self, Command, Config, ConfigError},
    emulation_test, logging,
    service::{Service, ServiceError},
};
use allonzy_cli::CliError;
#[cfg(feature = "egui")]
use allonzy_egui::EguiError;
use allonzy_ipc::{IpcError, IpcListenerCreationError};
use env_logger::Env;
use input_capture::InputCaptureError;
use input_emulation::InputEmulationError;
use std::{
    future::Future,
    io,
    process::{self, Child, Stdio},
};
use thiserror::Error;
use tokio::task::LocalSet;

#[derive(Debug, Error)]
enum AllonzyError {
    #[error(transparent)]
    Service(#[from] ServiceError),
    #[error(transparent)]
    IpcError(#[from] IpcError),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Capture(#[from] InputCaptureError),
    #[error(transparent)]
    Emulation(#[from] InputEmulationError),
    #[cfg(feature = "egui")]
    #[error(transparent)]
    Egui(#[from] EguiError),
    #[error(transparent)]
    Cli(#[from] CliError),
}

/// Subcommands that run a frontend; arguments after them are not
/// forwarded to the daemon we spawn.
const FRONTEND_SUBCOMMANDS: [&str; 2] = ["egui", "tui"];

fn main() {
    // init logging. The terminal frontend owns stdout/stderr, so logging
    // is off there unless explicitly requested.
    let default_level = if is_tui_invocation() { "off" } else { "info" };
    let env = Env::default().filter_or("ALLONZY_LOG_LEVEL", default_level);
    logging::init(env);

    if let Err(e) = run() {
        log::error!("{e}");
        if is_tui_invocation() {
            eprintln!("{e}");
        }
        process::exit(1);
    }
}

fn is_tui_invocation() -> bool {
    cfg!(feature = "tui") && std::env::args().skip(1).any(|a| a == "tui")
}

fn run() -> Result<(), AllonzyError> {
    let config = config::Config::new()?;
    match config.command() {
        Some(command) => match command {
            Command::TestEmulation(args) => run_async(emulation_test::run(config, args))?,
            Command::TestCapture(args) => run_async(capture_test::run(config, args))?,
            Command::Cli(cli_args) => run_async(allonzy_cli::run(cli_args))?,
            Command::Daemon => {
                // if daemon is specified we run the service
                match run_async(run_service(config)) {
                    Err(AllonzyError::Service(ServiceError::IpcListen(
                        IpcListenerCreationError::AlreadyRunning,
                    ))) => log::info!("service already running!"),
                    r => r?,
                }
            }
            #[cfg(feature = "egui")]
            Command::Egui => run_frontend(false, allonzy_egui::run)?,
            #[cfg(feature = "tui")]
            Command::Tui => run_frontend(true, allonzy_tui::run)?,
        },
        None => {
            //  otherwise start the service as a child process and
            //  run a frontend
            #[cfg(feature = "egui")]
            run_frontend(false, allonzy_egui::run)?;
            #[cfg(not(feature = "egui"))]
            {
                // run daemon if no graphical frontend is enabled
                match run_async(run_service(config)) {
                    Err(AllonzyError::Service(ServiceError::IpcListen(
                        IpcListenerCreationError::AlreadyRunning,
                    ))) => log::info!("service already running!"),
                    r => r?,
                }
            }
        }
    }

    Ok(())
}

/// Runs `frontend`, starting the service as a child process first unless
/// one is already running. A service we started is stopped afterwards.
/// `quiet` silences the child's output (needed for the terminal UI).
#[allow(dead_code)] // unused when every frontend feature is disabled
fn run_frontend<E>(
    quiet: bool,
    frontend: impl FnOnce() -> Result<(), E>,
) -> Result<(), AllonzyError>
where
    AllonzyError: From<E>,
{
    // Only spawn a new daemon if one isn't already running
    let mut service = if allonzy_ipc::is_service_running() {
        log::info!("daemon already running, connecting to existing instance");
        None
    } else {
        Some(start_service(quiet)?)
    };
    let res = frontend();
    if let Some(ref mut service) = service {
        #[cfg(unix)]
        {
            // on unix we give the service a chance to terminate gracefully
            let pid = service.id() as libc::pid_t;
            unsafe {
                libc::kill(pid, libc::SIGINT);
            }
            service.wait()?;
        }
        service.kill()?;
    }
    Ok(res?)
}

fn run_async<F, E>(f: F) -> Result<(), AllonzyError>
where
    F: Future<Output = Result<(), E>>,
    AllonzyError: From<E>,
{
    // create single threaded tokio runtime
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()?;

    // run async event loop
    Ok(runtime.block_on(LocalSet::new().run_until(f))?)
}

#[allow(dead_code)] // unused when every frontend feature is disabled
fn start_service(quiet: bool) -> Result<Child, io::Error> {
    // forward global options (e.g. --config) but not the frontend subcommand
    let args = std::env::args()
        .skip(1)
        .take_while(|a| !FRONTEND_SUBCOMMANDS.contains(&a.as_str()));
    let mut cmd = process::Command::new(std::env::current_exe()?);
    cmd.args(args).arg("daemon");
    if quiet {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
    }
    cmd.spawn()
}

async fn run_service(config: Config) -> Result<(), ServiceError> {
    let release_bind = config.release_bind();
    let config_path = config.config_path().to_owned();
    let mut service = Service::new(config).await?;
    log::info!("using config: {config_path:?}");
    log::info!("Press {release_bind:?} to release the mouse");
    service.run().await?;
    log::info!("service exited!");
    Ok(())
}
