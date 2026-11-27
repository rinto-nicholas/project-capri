use std::error::Error;

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo:rerun-if-changed=proto/vault_sync.proto");

    // Compile .proto schemas in pure Rust via `protox` so builds require zero external
    // `protoc` binaries on Windows 11 or Arch Linux.
    let file_descriptors = protox::compile(["proto/vault_sync.proto"], ["proto/"])?;
    prost_build::compile_fds(file_descriptors)?;
    Ok(())
}
