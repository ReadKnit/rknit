//! Native messaging host installer. A browser launches a native messaging host
//! from its per-user manifest directory, restricted to the extension IDs
//! listed in the manifest. Because manifests cannot pass command-line
//! arguments directly, this installer writes a wrapper script alongside the
//! manifest that invokes `rknit` with `--library` and `browser-host`.

use rknit_core::contract::{Error, Result};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The name the extension uses to request the host from the browser.
pub const HOST_NAME: &str = "org.readknit.library";

/// Returns the per-user native messaging hosts directory for `browser`
/// (`chrome`, `chromium`, `edge`, or `brave`) on macOS and Linux.
pub fn hosts_folder(browser: &str) -> Result<PathBuf> {
    let (mac, linux) = match browser {
        "chrome" => ("Google/Chrome", "google-chrome"),
        "chromium" => ("Chromium", "chromium"),
        "edge" => ("Microsoft Edge", "microsoft-edge"),
        "brave" => ("BraveSoftware/Brave-Browser", "BraveSoftware/Brave-Browser"),
        other => {
            return Err(Error::new(format!(
                "{} is not a supported browser (chrome, chromium, edge, brave): pass its native messaging hosts folder with --into",
                other
            )))
        }
    };
    let home = std::env::var("HOME").map_err(|_| {
        Error::new(
            "HOME is not set, so ReadKnit cannot find the browser's native messaging hosts folder: pass the folder with --into",
        )
    })?;
    let browsers = match std::env::consts::OS {
        "macos" => format!("{}/Library/Application Support/{}", home, mac),
        "linux" => format!("{}/.config/{}", home, linux),
        other => {
            return Err(Error::new(format!(
                "Unsupported OS {} for locating browser native messaging hosts; pass the directory with --into",
                other
            )))
        }
    };
    Ok(Path::new(&browsers).join("NativeMessagingHosts"))
}

/// Quotes `text` as a single word of a shell script.
fn quoted(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Returns whether `id` is a valid Chromium extension ID (32 lowercase letters `a`–`p`).
fn is_extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|letter| (b'a'..=b'p').contains(&letter))
}

/// Installs the native messaging host in `folder` for the given `extensions`.
/// Writes a wrapper script that invokes `program` (`rknit`) with `library` and
/// `browser-host`, along with the browser manifest pointing to that script.
/// Reinstalling overwrites any previous installation. Returns the manifest path.
pub fn install(folder: &Path, program: &Path, library: &str, extensions: &[String]) -> Result<PathBuf> {
    if let Some(other) = extensions.iter().find(|id| !is_extension_id(id)) {
        return Err(Error::new(format!(
            "{} is not a valid extension id: expected 32 lowercase letters (a–p), as shown in the extension's Settings and on the browser's extensions page",
            other
        )));
    }
    let library = std::path::absolute(library)?;
    std::fs::create_dir_all(folder)?;
    let script = folder.join(format!("{}.sh", HOST_NAME));
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\n# Written by `rknit share`: the browser runs it for the ReadKnit extension\nexec {} --library {} browser-host\n",
            quoted(&program.to_string_lossy()),
            quoted(&library.to_string_lossy())
        ),
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755))?;
    }
    let manifest = folder.join(format!("{}.json", HOST_NAME));
    let origins: Vec<String> = extensions
        .iter()
        .map(|id| format!("chrome-extension://{}/", id))
        .collect();
    std::fs::write(
        &manifest,
        format!(
            "{:#}\n",
            json!({
                "name": HOST_NAME,
                "description": "ReadKnit's library on this computer, for the ReadKnit extension",
                "path": script,
                "type": "stdio",
                "allowed_origins": origins,
            })
        ),
    )?;
    Ok(manifest)
}
