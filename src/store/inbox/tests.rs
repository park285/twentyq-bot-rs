use super::*;

impl Store {
    pub(in super::super) fn fixture_webhook(
        self: &Arc<Self>,
        prefix: &str,
        key: &SecretString,
    ) -> Result<Handler<Inbox, Inbox>, BoxError> {
        self.build_webhook(prefix, key, ADMISSION_TIMEOUT)
    }
}
