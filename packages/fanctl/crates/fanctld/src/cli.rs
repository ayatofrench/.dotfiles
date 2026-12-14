//! Command-line argument parsing for the `fanctld` binary.

use std::path::PathBuf;

use fanctl_core::{DEFAULT_CONFIG_PATH, DEFAULT_SOCKET_PATH};

/// Usage text printed for `--help` and on argument errors.
pub const HELP_TEXT: &str = "\
fanctld - GPU fan control daemon for fanctl

USAGE:
    fanctld [OPTIONS]

OPTIONS:
    --socket <PATH>              Unix socket path for the RPC server
                                 [env: FANCTL_SOCKET] [default: /run/fanctl/daemon.sock]
    --config <PATH>              TOML configuration file
                                 [env: FANCTL_CONFIG] [default: /var/lib/fanctl/config.toml]
    --mock                       Use the mock RTX 2070 SUPER backend instead of NVML
    --poll-interval-ms <MS>      Override the telemetry/control poll interval
    -h, --help                   Print this help message

Signal handling: SIGINT and SIGTERM trigger a clean shutdown that restores
automatic GPU fan control, removes the socket file, and exits.";

/// Default values for options that were not given on the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliDefaults {
    /// Socket path used when `--socket` is not given.
    pub socket: PathBuf,
    /// Config path used when `--config` is not given.
    pub config: PathBuf,
}

impl CliDefaults {
    /// Resolves defaults from the `FANCTL_SOCKET` and `FANCTL_CONFIG`
    /// environment variables, falling back to the compiled-in defaults.
    pub fn from_env() -> Self {
        let socket = std::env::var("FANCTL_SOCKET")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SOCKET_PATH));
        let config = std::env::var("FANCTL_CONFIG")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_CONFIG_PATH));
        Self { socket, config }
    }
}

impl Default for CliDefaults {
    fn default() -> Self {
        Self {
            socket: PathBuf::from(DEFAULT_SOCKET_PATH),
            config: PathBuf::from(DEFAULT_CONFIG_PATH),
        }
    }
}

/// Parsed command-line options for a daemon run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    /// Unix socket path for the RPC server.
    pub socket: PathBuf,
    /// TOML configuration file path.
    pub config: PathBuf,
    /// Run with the mock backend instead of NVML.
    pub mock: bool,
    /// Optional poll-interval override in milliseconds.
    pub poll_interval_ms: Option<u64>,
}

/// Result of parsing the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    /// Run the daemon with these options.
    Run(Cli),
    /// Print [`HELP_TEXT`] and exit successfully.
    Help,
}

/// Parses command-line arguments (excluding the program name).
///
/// `defaults` supplies the socket/config paths used when the corresponding
/// flags are absent. Both `--flag value` and `--flag=value` forms are
/// accepted.
///
/// # Errors
///
/// Returns a human-readable message for unknown flags, unexpected positional
/// arguments, missing option values, or an invalid `--poll-interval-ms`.
pub fn parse_cli<I, S>(args: I, defaults: &CliDefaults) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut socket = defaults.socket.clone();
    let mut config = defaults.config.clone();
    let mut mock = false;
    let mut poll_interval_ms: Option<u64> = None;

    let mut args = args.into_iter().map(|arg| arg.as_ref().to_string());
    while let Some(arg) = args.next() {
        // Split `--flag=value` into the flag and its inline value.
        let (flag, inline_value) = match arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => {
                (flag.to_string(), Some(value.to_string()))
            }
            _ => (arg.clone(), None),
        };

        let mut take_value = |flag: &str, inline: Option<String>| -> Result<String, String> {
            match inline {
                Some(value) => Ok(value),
                None => args
                    .next()
                    .ok_or_else(|| format!("option `{flag}` requires a value")),
            }
        };

        match flag.as_str() {
            "-h" | "--help" => {
                if inline_value.is_some() {
                    return Err("option `--help` does not take a value".to_string());
                }
                return Ok(CliCommand::Help);
            }
            "--mock" => {
                if inline_value.is_some() {
                    return Err("option `--mock` does not take a value".to_string());
                }
                mock = true;
            }
            "--socket" => {
                let value = take_value("--socket", inline_value)?;
                if value.is_empty() {
                    return Err("option `--socket` requires a non-empty path".to_string());
                }
                socket = PathBuf::from(value);
            }
            "--config" => {
                let value = take_value("--config", inline_value)?;
                if value.is_empty() {
                    return Err("option `--config` requires a non-empty path".to_string());
                }
                config = PathBuf::from(value);
            }
            "--poll-interval-ms" => {
                let value = take_value("--poll-interval-ms", inline_value)?;
                let parsed: u64 = value.parse().map_err(|_| {
                    format!("invalid value `{value}` for `--poll-interval-ms`: expected an integer")
                })?;
                if parsed == 0 {
                    return Err("`--poll-interval-ms` must be at least 1".to_string());
                }
                poll_interval_ms = Some(parsed);
            }
            other => {
                if other.starts_with('-') {
                    return Err(format!("unknown option `{other}`"));
                }
                return Err(format!("unexpected argument `{other}`"));
            }
        }
    }

    Ok(CliCommand::Run(Cli {
        socket,
        config,
        mock,
        poll_interval_ms,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> CliDefaults {
        CliDefaults {
            socket: PathBuf::from("/tmp/test.sock"),
            config: PathBuf::from("/tmp/test.toml"),
        }
    }

    fn parse(args: &[&str]) -> Result<CliCommand, String> {
        parse_cli(args, &defaults())
    }

    fn parse_run(args: &[&str]) -> Cli {
        match parse(args).expect("parse should succeed") {
            CliCommand::Run(cli) => cli,
            CliCommand::Help => panic!("expected Run, got Help"),
        }
    }

    #[test]
    fn compiled_in_defaults_match_core_constants() {
        let defaults = CliDefaults::default();
        assert_eq!(defaults.socket, PathBuf::from("/run/fanctl/daemon.sock"));
        assert_eq!(
            defaults.config,
            PathBuf::from("/var/lib/fanctl/config.toml")
        );
        assert_eq!(defaults.socket, PathBuf::from(DEFAULT_SOCKET_PATH));
        assert_eq!(defaults.config, PathBuf::from(DEFAULT_CONFIG_PATH));
    }

    #[test]
    fn no_arguments_uses_defaults() {
        let cli = parse_run(&[]);
        assert_eq!(
            cli,
            Cli {
                socket: PathBuf::from("/tmp/test.sock"),
                config: PathBuf::from("/tmp/test.toml"),
                mock: false,
                poll_interval_ms: None,
            }
        );
    }

    #[test]
    fn all_flags_in_separate_argument_form() {
        let cli = parse_run(&[
            "--socket",
            "/run/custom.sock",
            "--config",
            "/var/custom.toml",
            "--mock",
            "--poll-interval-ms",
            "250",
        ]);
        assert_eq!(
            cli,
            Cli {
                socket: PathBuf::from("/run/custom.sock"),
                config: PathBuf::from("/var/custom.toml"),
                mock: true,
                poll_interval_ms: Some(250),
            }
        );
    }

    #[test]
    fn all_flags_in_inline_value_form() {
        let cli = parse_run(&[
            "--socket=/run/custom.sock",
            "--config=/var/custom.toml",
            "--mock",
            "--poll-interval-ms=750",
        ]);
        assert_eq!(
            cli,
            Cli {
                socket: PathBuf::from("/run/custom.sock"),
                config: PathBuf::from("/var/custom.toml"),
                mock: true,
                poll_interval_ms: Some(750),
            }
        );
    }

    #[test]
    fn flags_override_defaults_individually() {
        let only_socket = parse_run(&["--socket", "/a.sock"]);
        assert_eq!(only_socket.socket, PathBuf::from("/a.sock"));
        assert_eq!(only_socket.config, PathBuf::from("/tmp/test.toml"));

        let only_config = parse_run(&["--config", "/b.toml"]);
        assert_eq!(only_config.socket, PathBuf::from("/tmp/test.sock"));
        assert_eq!(only_config.config, PathBuf::from("/b.toml"));
    }

    #[test]
    fn last_flag_wins_when_repeated() {
        let cli = parse_run(&[
            "--socket",
            "/first.sock",
            "--socket",
            "/second.sock",
            "--poll-interval-ms",
            "300",
            "--poll-interval-ms",
            "400",
        ]);
        assert_eq!(cli.socket, PathBuf::from("/second.sock"));
        assert_eq!(cli.poll_interval_ms, Some(400));
    }

    #[test]
    fn help_flags_print_help() {
        assert_eq!(parse(&["--help"]), Ok(CliCommand::Help));
        assert_eq!(parse(&["-h"]), Ok(CliCommand::Help));
        assert_eq!(
            parse(&["--socket", "/a.sock", "--help"]),
            Ok(CliCommand::Help)
        );
        assert_eq!(parse(&["--mock", "-h", "--bogus"]), Ok(CliCommand::Help));
        assert!(HELP_TEXT.contains("--socket"));
        assert!(HELP_TEXT.contains("--config"));
        assert!(HELP_TEXT.contains("--mock"));
        assert!(HELP_TEXT.contains("--poll-interval-ms"));
        assert!(HELP_TEXT.contains("FANCTL_SOCKET"));
        assert!(HELP_TEXT.contains("FANCTL_CONFIG"));
    }

    #[test]
    fn unknown_options_are_rejected() {
        let error = parse(&["--bogus"]).expect_err("unknown option");
        assert!(error.contains("unknown option `--bogus`"), "{error}");
        assert!(parse(&["-x"]).is_err());
        assert!(parse(&["--mock=true"]).is_err());
        assert!(parse(&["--help=1"]).is_err());
    }

    #[test]
    fn unexpected_positional_arguments_are_rejected() {
        let error = parse(&["extra"]).expect_err("positional argument");
        assert!(error.contains("unexpected argument `extra`"), "{error}");
    }

    #[test]
    fn missing_option_values_are_rejected() {
        for flag in ["--socket", "--config", "--poll-interval-ms"] {
            let error = parse(&[flag]).expect_err("missing value");
            assert!(error.contains("requires a value"), "{flag}: {error}");
        }
        // A following flag is consumed as the value; for paths this is accepted
        // as written, while for the numeric option it fails to parse.
        assert!(parse(&["--poll-interval-ms", "--mock"]).is_err());
    }

    #[test]
    fn empty_paths_are_rejected() {
        assert!(parse(&["--socket="]).is_err());
        assert!(parse(&["--config="]).is_err());
    }

    #[test]
    fn invalid_poll_intervals_are_rejected() {
        for value in ["abc", "-5", "1.5", "", "999999999999999999999999999999"] {
            let arg = format!("--poll-interval-ms={value}");
            let error = parse(&[arg.as_str()]).expect_err("invalid poll interval");
            assert!(
                error.contains("--poll-interval-ms"),
                "value {value:?}: {error}"
            );
        }
        let zero = parse(&["--poll-interval-ms", "0"]).expect_err("zero interval");
        assert!(zero.contains("at least 1"), "{zero}");
    }

    #[test]
    fn cli_defaults_can_be_supplied_by_caller() {
        let custom_defaults = CliDefaults {
            socket: PathBuf::from("/from/env.sock"),
            config: PathBuf::from("/from/env.toml"),
        };
        let command = parse_cli(["--mock"], &custom_defaults).expect("parse");
        assert_eq!(
            command,
            CliCommand::Run(Cli {
                socket: PathBuf::from("/from/env.sock"),
                config: PathBuf::from("/from/env.toml"),
                mock: true,
                poll_interval_ms: None,
            })
        );

        let overridden = parse_cli(["--socket", "/flag.sock"], &custom_defaults).expect("parse");
        match overridden {
            CliCommand::Run(cli) => {
                assert_eq!(cli.socket, PathBuf::from("/flag.sock"));
                assert_eq!(cli.config, PathBuf::from("/from/env.toml"));
            }
            CliCommand::Help => panic!("expected Run"),
        }
    }
}
