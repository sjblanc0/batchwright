use batchwright::{DESCRIPTION, VERSION};
use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "batchwright", version = VERSION, about = DESCRIPTION)]
struct Cli {}

fn main() {
    Cli::parse();
    println!("{DESCRIPTION}");
}
