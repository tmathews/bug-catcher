use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

/// Open the user's editor seeded with `initial`, returning the edited text.
///
/// The editor is resolved from `$VISUAL`, then `$EDITOR`, falling back to `vi`.
/// A leading `#` comment block can be included in `initial` as instructions;
/// any line starting with `#` is stripped from the result (git-commit style).
pub fn edit_text(initial: &str, filename_hint: &str) -> Result<String, String> {
    let editor = env::var("VISUAL")
        .or_else(|_| env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".to_string());

    // Write the seed content to a temp file. Using the process id keeps
    // concurrent invocations from clobbering each other.
    let path: PathBuf = env::temp_dir().join(format!("bugs-{}-{}", std::process::id(), filename_hint));
    fs::write(&path, initial).map_err(|e| format!("could not write temp file: {e}"))?;

    // Support editors configured with args, e.g. EDITOR="code --wait".
    let mut parts = editor.split_whitespace();
    let program = parts.next().unwrap_or("vi");
    let status = Command::new(program)
        .args(parts)
        .arg(&path)
        .status()
        .map_err(|e| format!("failed to launch editor '{editor}': {e}"))?;

    if !status.success() {
        let _ = fs::remove_file(&path);
        return Err("editor exited with an error; aborting".to_string());
    }

    let contents = fs::read_to_string(&path).map_err(|e| format!("could not read temp file: {e}"))?;
    let _ = fs::remove_file(&path);

    // Drop instruction/comment lines and trim trailing whitespace.
    let cleaned: String = contents
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(cleaned.trim().to_string())
}
