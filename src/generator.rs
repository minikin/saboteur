//! Calls to the external command that writes the mutants.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crate::config::Generator;
use crate::crew::spread;
use crate::exec::{self, Interrupt, Spec};
use crate::plan::Response;
use crate::stop::{Result, Stage, internal};
use crate::worker::{left, out_of_time};

/// A call only waits for the network, so this does not depend on the number of cores.
const CALLS_AT_ONCE: usize = 4;

pub struct Answers {
    /// Each with the number of its request. A failed call does not take the paid answers of the others with it.
    pub responses: Vec<(usize, Response)>,
    pub calls: usize,
    pub outcome: Result<()>,
}

/// Send all requests, a few at a time. The answers keep the order of the requests.
pub fn call_all(
    generator: &Generator,
    requests: &[Vec<u8>],
    deadline: Instant,
    interrupt: &Interrupt,
) -> Answers {
    let calls = AtomicUsize::new(0);
    let group = interrupt.group();
    let numbered: Vec<_> = requests.iter().enumerate().collect();
    let (responses, outcome) = spread(&numbered, CALLS_AT_ONCE, &group, |&(number, request)| {
        out_of_time(deadline)?;
        calls.fetch_add(1, Ordering::Relaxed);
        let answer = call(generator, request, left(deadline), &group)?;
        Ok((number, answer))
    });
    Answers {
        responses,
        calls: calls.into_inner(),
        outcome,
    }
}

fn call(
    generator: &Generator,
    request: &[u8],
    time_left: Duration,
    interrupt: &Interrupt,
) -> Result<Response> {
    // An empty folder, so a generator that looks around finds no tests.
    let blind = tempfile::tempdir().map_err(|e| internal("temporary folder", e))?;
    let argv = &generator.command;
    let spec = Spec {
        argv,
        cwd: blind.path(),
        only_env: Some(&generator.pass_env),
        env: &[],
        stdin: Some(request),
        limit: time_left.min(Duration::from_secs(generator.timeout_secs)),
    };
    let mut out = exec::run(&spec, Stage::Generator, interrupt)?;
    let why = if out.succeeded() {
        match serde_json::from_slice::<Response>(&out.stdout()?) {
            Ok(answer) if answer.schema == 1 && !answer.mutants.is_empty() => return Ok(answer),
            Ok(_) => "the answer has no mutants".to_owned(),
            Err(e) => format!("the answer is not valid ({e})"),
        }
    } else {
        "the generator failed".to_owned()
    };
    Err(out.failure(Stage::Generator, &why, argv)?.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_that_never_started_is_not_counted() {
        let generator = Generator {
            command: vec!["true".to_owned()],
            pass_env: Vec::new(),
            timeout_secs: 1,
        };
        let answers = call_all(
            &generator,
            &[Vec::new()],
            Instant::now(),
            &Interrupt::default(),
        );
        assert_eq!(answers.calls, 0);
        assert!(answers.outcome.is_err());
    }
}
