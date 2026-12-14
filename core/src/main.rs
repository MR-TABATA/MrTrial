use clap::Parser;

#[derive(Parser)]
#[command(name = "mrtrial", version)]
#[command(about = "MrTrial: check a GitHub repository before installing it, and try it in isolation / GitHub のリポジトリを、入れる前に調べて、隔離して試す")]
struct Cli {
    #[command(flatten)]
    args: mrtrial::trial::cli::TryArgs,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    mrtrial::trial::cli::run(Cli::parse().args).await
}
