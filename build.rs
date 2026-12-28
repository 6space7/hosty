// Release builds carry which build they are, so Hosty can tell whether a channel offers a newer one.
//   HOSTY_BUILD            number of commits the build is made from; 0 for a build made by hand
//   HOSTY_VERSION_SUFFIX   e.g. "-edge.214" for a build between releases
fn main() {
    for key in ["HOSTY_BUILD", "HOSTY_VERSION_SUFFIX"] {
        println!("cargo:rerun-if-env-changed={key}");
    }
    let build = std::env::var("HOSTY_BUILD")
        .ok()
        .filter(|b| b.parse::<u64>().is_ok())
        .unwrap_or_else(|| "0".into());
    let suffix = std::env::var("HOSTY_VERSION_SUFFIX").unwrap_or_default();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    println!("cargo:rustc-env=HOSTY_VERSION={version}{suffix}");
    println!("cargo:rustc-env=HOSTY_BUILD_NUMBER={build}");
}
