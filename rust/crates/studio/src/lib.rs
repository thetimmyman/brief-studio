pub mod error;
pub mod finish;
pub mod produce;
pub mod runner;
pub mod speech;
#[cfg(test)]
mod tests;
pub mod voice;

use std::env;

use clap::{Parser, Subcommand};

use crate::error::StudioError;
use crate::finish::{FinishArgs, rebuild_in, run_finish};
use crate::produce::{ProduceArgs, run_produce};
use crate::runner::SystemRunner;
use crate::voice::{VoiceArgs, run_voice};

#[derive(Parser)]
#[command(
    name = "brief-studio",
    about = "Narrate, check, master and version Brief Studio projects locally."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Make a local H.264/AAC master from a Brief Studio production ZIP, optionally save to v2.
    Finish(FinishArgs),
    /// Remaster saved media in the current Studio v2 folder.
    Rebuild,
    /// Add local narration to a saved project.
    Voice(VoiceArgs),
    /// Headless end-to-end production using the bundled editor and Playwright for Node.js.
    Produce(ProduceArgs),
}

pub fn dispatch(cli: Cli) -> Result<(), StudioError> {
    let runner = SystemRunner;
    match cli.command {
        Command::Finish(args) => run_finish(&args, &runner),
        Command::Rebuild => rebuild_in(&env::current_dir()?, &runner),
        Command::Voice(args) => run_voice(&args, &runner).map(|_| ()),
        Command::Produce(args) => run_produce(&args, &runner),
    }
}
