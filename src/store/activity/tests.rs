use super::*;

impl Meter {
    pub(crate) fn depth(&self) -> Option<u64> {
        self.latest.lock().unwrap().snapshot.depth()
    }
}
