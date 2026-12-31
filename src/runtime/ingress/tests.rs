use super::available;
use crate::store::{Error, Origin};
use tokio_util::sync::CancellationToken;

#[tokio::test(start_paused = true)]
async fn readiness_is_revoked_even_if_the_last_database_read_succeeds() {
    let stop = CancellationToken::new();
    assert!(available(&stop, async { Ok(Origin::Fresh) }).await);
    assert!(!available(&stop, async { Err(Error::MissingOrigin) }).await);
    assert!(!available(&stop, std::future::pending()).await);
    let shutdown = async {
        stop.cancel();
        Ok(Origin::Imported)
    };
    assert!(!available(&stop, shutdown).await);
    assert!(!available(&stop, async { panic!() }).await);
}
