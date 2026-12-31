#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub total: Option<i64>,
    pub cached_input: Option<i64>,
    pub cache_write: Option<i64>,
    pub reasoning_output: Option<i64>,
    pub tool_use_input: Option<i64>,
}

impl Usage {
    pub const fn reported(&self) -> bool {
        matches!(self.input, Some(0..)) && matches!(self.output, Some(0..))
    }
}
