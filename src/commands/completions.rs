use crate::cli::Cli;
use crate::error::JigError;
use clap::CommandFactory;
use clap_complete::generate;

pub fn run(shell: clap_complete::Shell) -> Result<(), JigError> {
    let mut cmd = Cli::command();
    let name = cmd.get_name().to_string();
    generate(shell, &mut cmd, name, &mut std::io::stdout());
    Ok(())
}
