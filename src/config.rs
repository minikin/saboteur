//! `saboteur.toml`. All knowledge about a project lives here.

use std::collections::BTreeMap;
use std::path::Path;

use globset::{Glob, GlobBuilder, GlobMatcher};
use regex::Regex;
use serde::Deserialize;

use crate::stop::{Result, Stop};

pub const FILE_NAME: &str = "saboteur.toml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    schema: u32,
    #[serde(default)]
    pub ignore: Vec<Pattern>,
    #[serde(default)]
    pub limits: Limits,
    pub generator: Generator,
    #[serde(rename = "target")]
    pub targets: Vec<Target>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Limits {
    pub baseline_secs: u64,
    pub total_secs: u64,
    pub mutant_floor_secs: u64,
    pub min_killed: usize,
    pub prompt_bytes: usize,
    pub test_bytes: usize,
    pub mutants_per_call: usize,
    pub max_generator_calls: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            baseline_secs: 1800,
            total_secs: 1500,
            mutant_floor_secs: 60,
            min_killed: 2,
            prompt_bytes: 26_000,
            test_bytes: 60_000,
            mutants_per_call: 5,
            max_generator_calls: 12,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Generator {
    pub command: Vec<String>,
    #[serde(default)]
    pub pass_env: Vec<String>,
    /// Variables that the commands of a target do not inherit. `None` picks those in `pass_env` that look secret.
    pub hide_env: Option<Vec<String>>,
    #[serde(default = "Generator::default_timeout")]
    pub timeout_secs: u64,
}

impl Generator {
    pub fn hidden_env(&self) -> Vec<String> {
        self.hide_env.clone().unwrap_or_else(|| {
            let secret = self.pass_env.iter().filter(|name| looks_secret(name));
            secret.cloned().collect()
        })
    }

    fn default_timeout() -> u64 {
        300
    }
}

fn looks_secret(name: &str) -> bool {
    const WORDS: [&str; 8] = [
        "KEY",
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "CREDENTIAL",
        "AUTH",
        "BEARER",
    ];
    let name = name.to_ascii_uppercase();
    WORDS.iter().any(|word| name.contains(word))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    Rust,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub name: String,
    #[serde(default)]
    pub root: String,
    pub language: Option<Language>,
    pub include: Vec<Pattern>,
    #[serde(default)]
    pub setup: Vec<Setup>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub check: Option<Vec<String>>,
    pub check_rejects: Option<Rejects>,
    pub test: Vec<Vec<String>>,
    #[serde(default)]
    pub narrow_test: Option<Vec<String>>,
    /// Later test commands run on the clean code only when a mutant gets that far.
    #[serde(default)]
    pub lazy_baseline: bool,
    pub evidence: Evidence,
    /// Test files that `advise` may show to the generator. `check` never reads this.
    pub tests: Option<Vec<Pattern>>,
    pub normalize: Option<Vec<String>>,
    #[serde(default)]
    pub prompt_hints: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setup {
    pub run: Vec<String>,
    /// Files, relative to the target root, whose content decides if the command runs again. Empty means every run.
    #[serde(default)]
    pub inputs: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "format", rename_all = "kebab-case", deny_unknown_fields)]
pub enum Evidence {
    JestJson,
    ExitCode {
        killed: Vec<i32>,
        #[serde(default)]
        no_tests: Vec<i32>,
    },
}

/// A glob in which `*` stops at `/`.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Pattern(GlobMatcher);

impl TryFrom<String> for Pattern {
    type Error = globset::Error;

    fn try_from(text: String) -> std::result::Result<Self, Self::Error> {
        let glob: Glob = GlobBuilder::new(&text).literal_separator(true).build()?;
        Ok(Self(glob.compile_matcher()))
    }
}

impl Pattern {
    pub fn matches(
        &self,
        path: &str,
    ) -> bool {
        self.0.is_match(path)
    }

    pub fn as_str(&self) -> &str {
        self.0.glob().glob()
    }
}

#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
pub struct Rejects(pub Regex);

impl TryFrom<String> for Rejects {
    type Error = regex::Error;

    fn try_from(text: String) -> std::result::Result<Self, Self::Error> {
        Regex::new(&text).map(Self)
    }
}

impl Config {
    pub fn parse(text: &str) -> Result<Self> {
        let config: Self =
            toml::from_str(text).map_err(|e| Stop::Usage(format!("invalid config: {e}")))?;
        config
            .validate()
            .map_err(|why| Stop::Usage(format!("invalid config: {why}")))?;
        Ok(config)
    }

    fn validate(&self) -> std::result::Result<(), String> {
        if self.schema != 1 {
            return Err(format!("schema {} is not supported", self.schema));
        }
        let limits = &self.limits;
        let numbers = [
            ("baseline_secs", limits.baseline_secs),
            ("total_secs", limits.total_secs),
            ("mutant_floor_secs", limits.mutant_floor_secs),
            ("min_killed", limits.min_killed as u64),
            ("prompt_bytes", limits.prompt_bytes as u64),
            ("test_bytes", limits.test_bytes as u64),
            ("mutants_per_call", limits.mutants_per_call as u64),
            ("max_generator_calls", limits.max_generator_calls as u64),
            ("generator.timeout_secs", self.generator.timeout_secs),
        ];
        if let Some((name, _)) = numbers.iter().find(|(_, value)| *value == 0) {
            return Err(format!("{name} must be at least 1"));
        }
        // It runs outside the repository, and a path inside it would let the change under test pick its own mutants.
        if !self
            .generator
            .command
            .first()
            .is_some_and(|program| Path::new(program).is_absolute())
        {
            return Err(
                "generator.command must start with an absolute path, such as [\"/usr/bin/env\", \
                 \"saboteur-claude\"]"
                    .to_owned(),
            );
        }
        if self.targets.is_empty() {
            return Err("at least one [[target]] is needed".to_owned());
        }
        for (index, target) in self.targets.iter().enumerate() {
            target
                .validate()
                .map_err(|why| format!("target {:?}: {why}", target.name))?;
            if self.targets[..index]
                .iter()
                .any(|other| other.name == target.name)
            {
                return Err(format!("target {:?} is defined twice", target.name));
            }
        }
        Ok(())
    }
}

impl Target {
    fn validate(&self) -> std::result::Result<(), String> {
        let root = Path::new(&self.root);
        if root.is_absolute()
            || root
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(
                "root must be a plain relative path, or left out for the repository root"
                    .to_owned(),
            );
        }
        if self.test.is_empty() {
            return Err("test needs at least one command".to_owned());
        }
        if let Some((key, _)) = self.commands().find(|(_, command)| command.is_empty()) {
            return Err(format!("{key} has an empty command"));
        }
        if self.check.is_some() != self.check_rejects.is_some() {
            return Err("check and check_rejects go together".to_owned());
        }
        self.validate_narrow_test()?;
        match &self.evidence {
            Evidence::JestJson
                if !self
                    .test
                    .iter()
                    .all(|c| c.iter().any(|a| a.contains("{report}"))) =>
            {
                Err("every jest-json test command needs {report}".to_owned())
            },
            Evidence::ExitCode { killed, no_tests }
                if killed.is_empty()
                    || killed.contains(&0)
                    || no_tests.iter().any(|c| *c == 0 || killed.contains(c)) =>
            {
                Err("exit-code needs killed codes, without 0 and without overlap".to_owned())
            },
            _ => Ok(()),
        }
    }

    fn validate_narrow_test(&self) -> std::result::Result<(), String> {
        for (name, cmd) in self.commands() {
            if name != "narrow_test" && cmd.iter().any(|arg| arg.contains("{test}")) {
                return Err(format!("{name} cannot use {{test}}; use narrow_test"));
            }
        }
        let Some(narrow) = &self.narrow_test else {
            return Ok(());
        };
        if !narrow.iter().any(|arg| arg.contains("{test}")) {
            return Err("narrow_test needs {test}".to_owned());
        }
        if matches!(self.evidence, Evidence::JestJson)
            && !narrow.iter().any(|arg| arg.contains("{report}"))
        {
            return Err("jest-json narrow_test needs {report}".to_owned());
        }
        Ok(())
    }

    /// Every command with its config key.
    fn commands(&self) -> impl Iterator<Item = (&'static str, &Vec<String>)> {
        let setup = self.setup.iter().map(|s| ("setup.run", &s.run));
        let check = self.check.iter().map(|c| ("check", c));
        let normalize = self.normalize.iter().map(|c| ("normalize", c));
        let test = self.test.iter().map(|c| ("test", c));
        let narrow = self.narrow_test.iter().map(|c| ("narrow_test", c));
        setup
            .chain(check)
            .chain(normalize)
            .chain(test)
            .chain(narrow)
    }

    /// The path relative to the target root, when this target covers it.
    pub fn covers<'p>(
        &self,
        path: &'p str,
    ) -> Option<&'p str> {
        let local = self.local(path)?;
        self.include
            .iter()
            .any(|p| p.matches(local))
            .then_some(local)
    }

    pub fn may_show(
        &self,
        path: &str,
    ) -> bool {
        let patterns = self.tests.as_deref().unwrap_or_default();
        self.local(path)
            .is_some_and(|local| patterns.iter().any(|p| p.matches(local)))
    }

    pub fn is_rust(&self) -> bool {
        self.language == Some(Language::Rust)
    }

    pub fn local<'p>(
        &self,
        path: &'p str,
    ) -> Option<&'p str> {
        if self.root.is_empty() {
            return Some(path);
        }
        path.strip_prefix(self.root.trim_end_matches('/'))?
            .strip_prefix('/')
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const BASE: &str = r#"
schema = 1
[generator]
command = ["/bin/gen"]
[[target]]
name = "a"
root = "web"
include = ["src/**/*.{ts,tsx}"]
test = [["t"]]
evidence = { format = "exit-code", killed = [1] }
"#;

    #[test]
    fn a_target_covers_only_its_own_root() {
        let config = Config::parse(BASE).unwrap();
        let target = &config.targets[0];
        assert_eq!(target.covers("web/src/a/b.ts"), Some("src/a/b.ts"));
        assert_eq!(target.covers("websrc/b.ts"), None);
        assert_eq!(target.covers("web/src/b.mts"), None);
        let tests = BASE.replace("name = \"a\"", "name = \"a\"\ntests = [\"tests/*.ts\"]");
        let target = &Config::parse(&tests).unwrap().targets[0];
        assert!(target.may_show("web/tests/a.ts") && !target.may_show("tests/a.ts"));
    }

    #[test]
    fn secrets_of_the_generator_are_hidden_unless_the_config_names_them() {
        let hidden = |lines: &str| {
            let text = BASE.replace("[generator]", &format!("[generator]\n{lines}"));
            Config::parse(&text).unwrap().generator.hidden_env()
        };
        let plain = r#""HOME", "PATH", "USER", "CODEX_HOME", "OPENAI_BASE_URL", "SABOTEUR_MODEL""#;
        for secret in [
            "OPENAI_API_KEY",
            "CLAUDE_CODE_OAUTH_TOKEN",
            "AWS_SECRET_ACCESS_KEY",
            "MY_SECRET",
            "db_password",
            "PASSWD",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "MY_AUTH",
            "MY_BEARER",
        ] {
            assert_eq!(
                hidden(&format!("pass_env = [{plain}, \"{secret}\"]")),
                [secret]
            );
        }
        assert_eq!(hidden("pass_env = [\"A_KEY\"]\nhide_env = [\"B\"]"), ["B"]);
        assert_eq!(
            hidden("pass_env = [\"A_KEY\"]\nhide_env = []"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_example_configs_are_valid() {
        for text in [
            include_str!("../saboteur.toml"),
            include_str!("../examples/rust.toml"),
            include_str!("../examples/typescript.toml"),
            include_str!("../examples/python.toml"),
            include_str!("../examples/go.toml"),
        ] {
            Config::parse(text).unwrap();
        }
    }

    #[test]
    fn unsafe_or_unclear_configs_are_refused() {
        for (from, to) in [
            ("schema = 1", "schema = 2"),
            ("\"/bin/gen\"", "\"./gen\""),
            ("killed = [1]", "killed = [0]"),
            ("killed = [1]", "killed = [1], no_tests = [1]"),
            (
                "format = \"exit-code\", killed = [1]",
                "format = \"jest-json\"",
            ),
            ("root = \"web\"", "root = \"../web\""),
            ("root = \"web\"", "root = \"./web\""),
            ("name = \"a\"", "name = \"a\"\ncheck_rejects = \"x\""),
            ("schema = 1", "schema = 1\nlimits = { baseline_secs = 0 }"),
            ("name = \"a\"", "name = \"a\"\ntypo = 1"),
            ("name = \"a\"", "name = \"a\"\ncheck = [\"c\"]"),
            ("schema = 1", "schema = 1\nlimits = { min_killed = 0 }"),
            ("schema = 1", "schema = 1\nlimits = { test_bytes = 0 }"),
            (
                "test = [[\"t\"]]",
                "test = []\ncheck = [\"c\"]\ncheck_rejects = \"x\"",
            ),
        ] {
            assert!(BASE.contains(from));
            assert!(
                matches!(Config::parse(&BASE.replace(from, to)), Err(Stop::Usage(_))),
                "{to}"
            );
        }
    }

    #[test]
    fn an_empty_command_is_refused_by_name() {
        for (key, from, to) in [
            (
                "setup.run",
                "root =",
                "setup = [{ run = [\"s\"] }, { run = [] }]\nroot =",
            ),
            (
                "check",
                "root =",
                "check = []\ncheck_rejects = \"x\"\nroot =",
            ),
            ("normalize", "root =", "normalize = []\nroot ="),
            ("test", "[[\"t\"]]", "[[\"t\"], []]"),
            ("narrow_test", "root =", "narrow_test = []\nroot ="),
        ] {
            let Err(Stop::Usage(message)) = Config::parse(&BASE.replace(from, to)) else {
                panic!("{to} was accepted");
            };
            assert!(
                message.contains(&format!("{key} has an empty command")),
                "{message}"
            );
        }
    }

    #[test]
    fn narrow_test_requires_test_and_report_when_jest_json() {
        let valid =
            Config::parse(&BASE.replace("root =", "narrow_test = [\"t\", \"{test}\"]\nroot ="))
                .unwrap();
        assert_eq!(
            valid.targets[0].narrow_test.as_deref(),
            Some(&["t".to_owned(), "{test}".to_owned()][..])
        );

        let Err(Stop::Usage(missing_test)) =
            Config::parse(&BASE.replace("root =", "narrow_test = [\"t\"]\nroot ="))
        else {
            panic!("narrow_test without {{test}} was accepted");
        };
        assert!(
            missing_test.contains("narrow_test needs {test}"),
            "{missing_test}"
        );

        let jest_base = BASE
            .replace("[[\"t\"]]", "[[\"t\", \"{report}\"]]")
            .replace(
                "format = \"exit-code\", killed = [1]",
                "format = \"jest-json\"",
            );
        Config::parse(&jest_base.replace(
            "root =",
            "narrow_test = [\"t\", \"{test}\", \"{report}\"]\nroot =",
        ))
        .unwrap();
        let Err(Stop::Usage(missing_report)) = Config::parse(
            &jest_base.replace("root =", "narrow_test = [\"t\", \"{test}\"]\nroot ="),
        ) else {
            panic!("jest-json narrow_test without {{report}} was accepted");
        };
        assert!(
            missing_report.contains("jest-json narrow_test needs {report}"),
            "{missing_report}"
        );
        let Err(Stop::Usage(in_test)) =
            Config::parse(&BASE.replace("test = [[\"t\"]]", "test = [[\"t\", \"{test}\"]]"))
        else {
            panic!("test command with {{test}} was accepted");
        };
        assert!(in_test.contains("cannot use {test}"), "{in_test}");
        let Err(Stop::Usage(in_check)) = Config::parse(&BASE.replace(
            "test = [[\"t\"]]",
            "check = [\"c\", \"{test}\"]\ncheck_rejects = \"err\"\ntest = [[\"t\"]]",
        )) else {
            panic!("check command with {{test}} was accepted");
        };
        assert!(in_check.contains("cannot use {test}"), "{in_check}");
    }

    proptest! {
        #[test]
        fn narrow_test_without_test_placeholder_is_always_rejected(
            args in prop::collection::vec("[a-zA-Z0-9_-]{1,12}", 1..5),
        ) {
            let rendered = args
                .iter()
                .map(|arg| format!("{arg:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let config = BASE.replace("root =", &format!("narrow_test = [{rendered}]\nroot ="));
            prop_assert!(matches!(Config::parse(&config), Err(Stop::Usage(_))));
        }

        #[test]
        fn narrow_test_with_test_placeholder_parses_for_exit_code(
            prefix in prop::collection::vec("[a-zA-Z0-9_-]{1,12}", 0..3),
            suffix in prop::collection::vec("[a-zA-Z0-9_-]{1,12}", 0..3),
        ) {
            let mut args = prefix;
            args.push("run:{test}".to_owned());
            args.extend(suffix);
            let rendered = args
                .iter()
                .map(|arg| format!("{arg:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let config = BASE.replace("root =", &format!("narrow_test = [{rendered}]\nroot ="));
            let parsed = Config::parse(&config).unwrap();
            prop_assert_eq!(parsed.targets[0].narrow_test.as_ref(), Some(&args));
        }
    }

    #[test]
    fn a_relative_generator_command_shows_how_to_use_env() {
        for bad in ["\"./gen\"", "\"saboteur-claude\""] {
            let Err(Stop::Usage(message)) = Config::parse(&BASE.replace("\"/bin/gen\"", bad))
            else {
                panic!("{bad} was accepted");
            };
            assert!(
                message.contains(
                    "generator.command must start with an absolute path, such as \
                     [\"/usr/bin/env\", \"saboteur-claude\"]"
                ),
                "{message}"
            );
        }
    }
}
