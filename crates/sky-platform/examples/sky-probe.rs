//! Print the Linux platform probe report as JSON (no pixels or secrets).
//! Run: `cargo run -p sky-platform --example sky-probe`

fn main() {
    #[cfg(target_os = "linux")]
    {
        let report = sky_platform::linux::probe();
        match serde_json::to_string_pretty(&report) {
            Ok(json) => println!("{json}"),
            Err(err) => {
                eprintln!("failed to serialize probe report: {err}");
                std::process::exit(1);
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        println!("{{\"error\":\"sky-probe is only implemented on Linux\"}}");
    }
}
