//! Transport boundary for the lifecycle replay child.

pub const ENV: &str = "TOD_LIFECYCLE_REPLAY";

pub fn active() -> bool {
    std::env::var_os(ENV).as_deref() == Some(std::ffi::OsStr::new("1"))
}

pub fn require_writes(operation: &str) -> anyhow::Result<()> {
    anyhow::ensure!(!active(), "{operation} is disabled in lifecycle replay");
    Ok(())
}
