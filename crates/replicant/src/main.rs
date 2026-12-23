use anyhow::Result;
use duplex_replicant::{CliAction, Replicant, ReplicantConfig};

fn main() -> Result<()> {
    let config = match ReplicantConfig::from_env_and_args(std::env::args())? {
        CliAction::Help => {
            println!("{}", ReplicantConfig::usage());
            return Ok(());
        }
        CliAction::Run(cfg) => cfg,
    };

    futures_lite::future::block_on(async move {
        let replicant = Replicant::start(config)?;
        replicant.run().await
    })
}
