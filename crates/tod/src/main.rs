//! Thin launcher. All application code lives in `tod-ui` (the window), `tod-core`
//! (policy and orchestration), `tod-agent` (agent transport), and `tod-store`
//! (persistence).

fn main() -> std::process::ExitCode {
    tod_build_stamp::install();
    match tod_ui::run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("tod: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}
