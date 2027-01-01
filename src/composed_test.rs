// SilenceEvolution
// Copyright (C) 2026 Oscar Alvarez Gonzalez

use crate::*;

/// Silence's composed test: an ordered list of tests (by name) which are executed in a row by the
/// admin panel, stopping at the first failing test.
/// NOTE: composed tests are stored under the project's `tests/composed` folder.
#[derive(
    Clone,
    PartialEq,
    Constructor,
    Builder,
    Serialize,
    Deserialize,
    Getters,
    MutGetters,
    Patch,
    Debug,
)]
#[patch(attribute(derive(Clone, PartialEq, Constructor, Builder, Serialize, Deserialize, Debug)))]
#[builder(default, pattern = "mutable", setter(strip_option))]
#[getset(get = "pub", get_mut = "pub")]
pub struct ComposedTest {
    name: CompactString,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[patch(skip_wrap)]
    description: Option<CompactString>,

    /// Names of the tests, in the order they are executed.
    steps: CheapVec<CompactString>,
}

impl ComposedTest {
    /// Checks whether the composed test is valid.
    pub fn validate(&self) -> Result<()> {
        if self.name.trim().is_empty() {
            bail!("A composed test must have a name.");
        }

        if self.steps.is_empty() {
            bail!("The composed test `{}` doesn't have any tests.", self.name);
        }

        Ok(())
    }
}

impl Default for ComposedTest {
    fn default() -> Self {
        Self {
            name: "My composed test".into(),
            description: None,
            steps: CheapVec::new(),
        }
    }
}
