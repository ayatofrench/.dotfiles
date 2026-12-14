//! `fanctld` binary entry point.

use std::collections::HashSet;
use std::process::ExitCode;

use fanctl_core::load_config_or_default;
use fanctld::{
    Cli, CliCommand, CliDefaults, Daemon, DaemonOptions, HELP_TEXT, LiveSystemBackend,
    MockBackend, install_signal_handlers, parse_cli,
};

fn main() -> ExitCode {
    let args = std::env::args().skip(1);
    let defaults = CliDefaults::from_env();
    match parse_cli(args, &defaults) {
        Ok(CliCommand::Help) => {
            println!("{HELP_TEXT}");
            ExitCode::SUCCESS
        }
        Ok(CliCommand::Run(cli)) => match run(cli) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("fanctld: {error}");
                ExitCode::FAILURE
            }
        },
        Err(message) => {
            eprintln!("fanctld: {message}\n\n{HELP_TEXT}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    // Install SIGINT/SIGTERM handlers before touching hardware so an early stop
    // request is still honored.
    install_signal_handlers()?;

    // Saved channel IDs keep previously configured hwmon channels visible even
    // when their fan is currently stopped and automatic control is off.
    let saved_ids: HashSet<String> = if cli.mock {
        HashSet::new()
    } else {
        match load_config_or_default(&cli.config) {
            Ok(config) => config
                .channels
                .into_iter()
                .map(|channel| channel.id)
                .collect(),
            Err(_) => HashSet::new(),
        }
    };

    let options = DaemonOptions {
        socket_path: cli.socket,
        config_path: cli.config,
        poll_interval_override: cli.poll_interval_ms,
    };

    // Each branch names the concrete backend type, so the daemon is
    // instantiated separately for the mock and live cases.
    let daemon = if cli.mock {
        Daemon::new(MockBackend::new(), options)
    } else {
        let backend = LiveSystemBackend::new(&saved_ids)?;
        Daemon::new(backend, options)
    };

    eprintln!(
        "fanctld: starting on {} (config {}, backend {})",
        daemon.socket_path().display(),
        daemon.config_path().display(),
        if cli.mock { "mock" } else { "nvml+hwmon" }
    );

    daemon.run()?;
    eprintln!("fanctld: stopped cleanly; automatic fan control restored");
    Ok(())
}
