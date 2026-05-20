use crate::error::JigError;

/// Emit a shell-specific registration snippet that enables dynamic completions.
///
/// When sourced, these snippets tell the shell to invoke `jig` itself (with the
/// COMPLETE env var set) whenever the user requests completions. This lets the
/// binary return live jig and VM names at tab-press time.
pub fn run(shell: clap_complete::Shell) -> Result<(), JigError> {
    let snippet = match shell {
        clap_complete::Shell::Bash => "source <(COMPLETE=bash jig)",
        clap_complete::Shell::Zsh => "source <(COMPLETE=zsh jig)",
        clap_complete::Shell::Fish => "source (COMPLETE=fish jig | psub)",
        clap_complete::Shell::Elvish => "eval (E:COMPLETE=elvish jig | slurp)",
        clap_complete::Shell::PowerShell => {
            "COMPLETE=powershell jig | Invoke-Expression"
        }
        // clap_complete::Shell is non-exhaustive
        _ => {
            return Err(JigError::Command {
                context: "completions".to_string(),
                detail: format!("Unsupported shell: {shell}"),
            });
        }
    };
    println!("{snippet}");
    Ok(())
}
