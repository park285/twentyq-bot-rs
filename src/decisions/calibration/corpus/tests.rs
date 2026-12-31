use super::*;

impl Corpus {
    pub(crate) fn labeled_inputs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.pending.values().map(|entry| {
            let input = entry.request["input"]
                .as_str()
                .expect("serialized decision input");
            (input, entry.expected.as_str())
        })
    }
}
