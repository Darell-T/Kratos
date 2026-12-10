mod bench;
mod bench_turns;
mod normalize;

use kratos_api_client::ClientError;

pub use bench::BenchReport;
pub use bench_turns::{TurnBenchReport, bench_turns};
pub use normalize::Normalizer;

#[derive(Debug, thiserror::Error)]
pub enum BenchError {
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("{0}")]
    Failed(String),
}

impl From<std::io::Error> for BenchError {
    fn from(error: std::io::Error) -> BenchError {
        BenchError::Client(ClientError::Io(error))
    }
}
