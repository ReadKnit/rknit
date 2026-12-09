//! Installs the host for a browser. A browser runs a native messaging host
//! when it finds the host's manifest in a per-user folder, and only for the
//! extensions the manifest lists. The manifest names a program without
//! arguments, so it names a script written next to it, and the script runs
//! `rknit` on the shared library.

use rknit_core::contract::{Error, Result};
use serde_json::json;
use std::path::{Path, PathBuf};

/// The name the extension uses to request the host from the browser.
pub const HOST_NAME: &str = "org.readknit.library";

/// Returns the folder that `browser` (chrome, chromium, edge or brave) reads
/// the user's native messaging hosts from, on macOS and Linux.
pub fn hosts_folder(browser: &str) -> Result<PathBuf> {
    let (mac, linux) = match browser {
        "chrome" => ("Google/Chrome", "google-chrome"),
        "chromium" => ("Chromium", "chromium"),
        "edge" => ("Microsoft Edge", "microsoft-edge"),
        "brave" => ("BraveSoftware/Brave-Browser", "BraveSoftware/Brave-Browser"),
        other => {
            return Err(Error::new(format!(
                "{} is no browser ReadKnit knows the folder of (chrome, chromium, edge, brave): name the folder it reads its native messaging hosts from with --into",
                other
            )))
        }
    };
    let home = std::env::var("HOME")
        .map_err(|_| Error::new("No home folder to find the browser's in: name the folder with --into"))?;
    let browsers = match std::env::consts::OS {
        "macos" => format!("{}/Library/Application Support/{}", home, mac),
        "linux" => format!("{}/.config/{}", home, linux),
        other => {
            return Err(Error::new(format!(
                "ReadKnit does not know where a browser finds its native messaging hosts on {}",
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

/// Returns whether `id` has the form of a browser extension id: 32 letters, a to p.
fn is_extension_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|letter| (b'a'..=b'p').contains(&letter))
}

/// Installs the host in `folder`, where a browser reads its native
/// messaging hosts from, for the extensions with the ids `extensions`. It
/// writes the script that runs `program` (`rknit`) on the library at
/// `library`, and the manifest that names the script. Returns the
/// manifest's path. Installing again replaces the previous installation:
/// the last library and extensions given are the ones in effect.
pub fn install(folder: &Path, program: &Path, library: &str, extensions: &[String]) -> Result<PathBuf> {
    if let Some(other) = extensions.iter().find(|id| !is_extension_id(id)) {
        return Err(Error::new(format!(
            "{} is no extension's id: it is 32 letters, as the extension's Settings and the browser's extensions page show it",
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
