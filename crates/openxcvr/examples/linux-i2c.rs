//! Read a live transceiver's identity through [`openxcvr::xcvr::open_i2c`].
//!
//! The open detects the memory layout and revision. The handle reads identity
//! without exposing payload writes; it selects the required page when needed.
//! The default options reject unknown revisions and do not acknowledge a
//! startup interrupt.
//!
//! ```sh
//! LINUX_I2C_BUS=/dev/i2c-1 cargo run -p openxcvr --features linux-i2c --example linux-i2c
//! ```

#[cfg(all(feature = "linux-i2c", target_os = "linux"))]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use openxcvr::xcvr::{json, open_i2c, Area, OpenOptions};

    let bus = std::env::var("LINUX_I2C_BUS").unwrap_or_else(|_| "/dev/i2c-1".to_owned());
    let mut module = open_i2c(bus, OpenOptions::default())?;
    let identity = module.identity()?;
    println!(
        "{}",
        json::area(Area::Identity, identity.standard, &identity.values())?
    );
    Ok(())
}

#[cfg(not(all(feature = "linux-i2c", target_os = "linux")))]
fn main() {
    eprintln!("this example requires `--features linux-i2c` on Linux");
}
