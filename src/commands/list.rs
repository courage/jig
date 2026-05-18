use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::types::JigState;

struct ListOutput {
    jigs: Vec<JigEntry>,
    verbose: bool,
}

struct JigEntry {
    name: String,
    description: Option<String>,
    state: JigState,
    vm: Option<String>,
    repos: Vec<String>,
    created: String,
}

impl CommandOutput for ListOutput {
    fn print_human(&self) {
        if self.jigs.is_empty() {
            println!("No jigs found.");
            return;
        }

        // Calculate column widths
        let max_name = self
            .jigs
            .iter()
            .map(|b| b.name.len())
            .max()
            .unwrap_or(4)
            .max(4);
        let max_state = 7; // "shelved" is longest

        if self.verbose {
            println!(
                "{:<width_name$}  {:<width_state$}  {:<8}  {:<18}  {:<20}  DESCRIPTION",
                "NAME", "STATE", "VM", "CREATED", "REPOS",
                width_name = max_name, width_state = max_state,
            );

            for b in &self.jigs {
                let vm = b.vm.as_deref().unwrap_or("-");
                let desc = b.description.as_deref().unwrap_or("");
                let repos = b.repos.join(", ");
                println!(
                    "{:<width_name$}  {:<width_state$}  {:<8}  {:<18}  {:<20}  {}",
                    b.name,
                    b.state.to_string(),
                    vm,
                    b.created,
                    repos,
                    desc,
                    width_name = max_name,
                    width_state = max_state,
                );
            }
        } else {
            println!(
                "{:<width_name$}  {:<width_state$}  {:<8}  DESCRIPTION",
                "NAME", "STATE", "VM",
                width_name = max_name, width_state = max_state,
            );

            for b in &self.jigs {
                let vm = b.vm.as_deref().unwrap_or("-");
                let desc = b.description.as_deref().unwrap_or("");
                println!(
                    "{:<width_name$}  {:<width_state$}  {:<8}  {}",
                    b.name,
                    b.state.to_string(),
                    vm,
                    desc,
                    width_name = max_name,
                    width_state = max_state,
                );
            }
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jigs": self.jigs.iter().map(|b| serde_json::json!({
                "name": b.name,
                "description": b.description,
                "state": b.state.to_string(),
                "vm": b.vm,
                "repos": b.repos,
                "created": b.created,
            })).collect::<Vec<_>>(),
        })
    }
}

pub fn run(
    config: &Config,
    filter: Option<&str>,
    state_filter: Option<&str>,
    verbose: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Parse state filter
    let state: Option<JigState> = match state_filter {
        Some("active") => Some(JigState::Active),
        Some("shelved") => Some(JigState::Shelved),
        Some(other) => {
            return Err(JigError::Command {
                context: "parsing --state filter".to_string(),
                detail: format!("Unknown state \"{other}\". Valid values: active, shelved"),
            });
        }
        None => None,
    };

    // Read all jig metadata
    let names = helpers::list_jig_names(&config.root)?;
    let vm_map = helpers::scan_vm_attachments(config)?;

    let mut jigs = Vec::new();
    for name in &names {
        let meta = match helpers::read_meta(&config.root, name) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(jig = name, error = %e, "skipping jig with unreadable metadata");
                continue;
            }
        };

        // Apply state filter
        if let Some(ref s) = state {
            if meta.jig.state != *s {
                continue;
            }
        }

        // Apply substring filter
        if let Some(f) = filter {
            let f_lower = f.to_lowercase();
            let matches_name = meta.jig.name.to_lowercase().contains(&f_lower);
            let matches_desc = meta
                .jig
                .description
                .as_ref()
                .map(|d| d.to_lowercase().contains(&f_lower))
                .unwrap_or(false);
            if !matches_name && !matches_desc {
                continue;
            }
        }

        jigs.push(JigEntry {
            name: meta.jig.name.clone(),
            description: meta.jig.description.clone(),
            state: meta.jig.state,
            vm: vm_map.get(&meta.jig.name).cloned(),
            repos: meta.repos.iter().map(|r| r.name.clone()).collect(),
            created: meta.jig.created.format("%Y-%m-%d %H:%M").to_string(),
        });
    }

    let output = ListOutput { jigs, verbose };
    output.print(format);
    Ok(())
}
