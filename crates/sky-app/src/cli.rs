//! Command-line interface for the single-instance `sky` binary.

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "sky",
    version = env!("CARGO_PKG_VERSION"),
    about = "sky — local-first voice/text desktop copilot"
)]
pub struct Cli {
    /// Toggle the capsule bar (shows or hides it)
    #[arg(long)]
    pub toggle: bool,
    /// Show the capsule bar
    #[arg(long)]
    pub show: bool,
    /// Hide the capsule bar
    #[arg(long)]
    pub hide: bool,
    /// Stop the active turn / cancel pending work
    #[arg(long)]
    pub stop: bool,
    /// Quit the running sky instance
    #[arg(long)]
    pub quit: bool,
    /// Check whether a sky instance is listening
    #[arg(long)]
    pub ping: bool,
    /// Print platform probe JSON and exit (Linux COSMIC/X11 capabilities)
    #[arg(long)]
    pub probe: bool,
    /// Download and verify model files into the cache dir, then exit
    #[arg(long, value_name = "MODEL_ID")]
    pub download: Option<String>,
}

impl Cli {
    pub fn ipc_command(&self) -> Option<sky_platform::IpcCommand> {
        use sky_platform::IpcCommand;
        if self.toggle {
            Some(IpcCommand::Toggle)
        } else if self.show {
            Some(IpcCommand::Show)
        } else if self.hide {
            Some(IpcCommand::Hide)
        } else if self.stop {
            Some(IpcCommand::Stop)
        } else if self.quit {
            Some(IpcCommand::Quit)
        } else if self.ping {
            Some(IpcCommand::Ping)
        } else {
            None
        }
    }

    pub fn is_default_launch(&self) -> bool {
        !self.probe && self.download.is_none() && self.ipc_command().is_none()
    }
}

pub fn probe_json() -> String {
    #[cfg(target_os = "linux")]
    {
        match serde_json::to_string_pretty(&sky_platform::linux::probe()) {
            Ok(s) => s,
            Err(e) => format!("{{\"error\":\"{}\"}}", e),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        "{\"error\":\"--probe is only implemented on Linux\"}".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn parses_flags_into_ipc_commands() {
        let cli = Cli::try_parse_from(["sky", "--toggle"]).unwrap();
        assert_eq!(cli.ipc_command(), Some(sky_platform::IpcCommand::Toggle));
        assert!(!cli.is_default_launch());
        assert_eq!(
            Cli::try_parse_from(["sky", "--stop"])
                .unwrap()
                .ipc_command(),
            Some(sky_platform::IpcCommand::Stop)
        );
        let launch = Cli::try_parse_from(["sky"]).unwrap();
        assert!(launch.is_default_launch());
        let probe = Cli::try_parse_from(["sky", "--probe"]).unwrap();
        assert!(probe.probe);
        assert!(!probe.is_default_launch());
        let download = Cli::try_parse_from(["sky", "--download", "lfm3_vl_2b"]).unwrap();
        assert_eq!(download.download.as_deref(), Some("lfm3_vl_2b"));
        assert!(!download.is_default_launch());
        assert!(download.ipc_command().is_none());
        let missing = Cli::try_parse_from(["sky", "--download"]);
        assert!(missing.is_err());
    }

    #[test]
    fn help_and_version_parse() {
        let err = Cli::try_parse_from(["sky", "--version"]).unwrap_err();
        assert!(matches!(err.kind(), clap::error::ErrorKind::DisplayVersion));
    }
}
