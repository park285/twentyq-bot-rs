use super::*;

impl PropertyTrace {
    pub(crate) const fn limits(&self) -> (f64, f64) {
        (self.scope_min, self.answer_min)
    }
}
