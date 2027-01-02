//! Calls to the external command that writes the mutants.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::config::Generator;
use crate::crew::spread;
use crate::exec::{self, Interrupt, Spec};
use crate::plan::Response;
use crate::stop::{Failure, Result, Stage, internal};
use crate::worker::{left, out_of_time};

/// A call only waits for the network, so this does not depend on the number of cores.
const CALLS_AT_ONCE: usize = 4;
/// Calls that do not wait for the clean code. Code that is broken from the start costs no more than these.
const EARLY_CALLS: usize = 4;

/// Opens when the clean code passes its tests, and holds the end of the time for the calls after that.
#[derive(Default)]
pub struct Gate {
    deadline: Mutex<Option<Instant>>,
    opened: Condvar,
}

impl Gate {
    pub fn open(
        &self,
        deadline: Instant,
    ) {
        let mut slot = self.deadline.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(deadline);
            self.opened.notify_all();
        }
    }

    fn wait(
        &self,
        interrupt: &Interrupt,
    ) -> Result<Instant> {
        let mut slot = self.deadline.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if interrupt.is_set() {
                return Err(Failure::new(Stage::Interrupted, "stopped by a signal").into());
            }
            if let Some(deadline) = *slot {
                return Ok(deadline);
            }
            (slot, _) = self
                .opened
                .wait_timeout(slot, Duration::from_millis(50))
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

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
    clean: &Gate,
    interrupt: &Interrupt,
) -> Answers {
    call_all_with(generator, requests, deadline, clean, interrupt, |_, _| {})
}

/// Send all requests and pass each valid answer to `on_answer` as soon as it arrives.
pub fn call_all_with(
    generator: &Generator,
    requests: &[Vec<u8>],
    deadline: Instant,
    clean: &Gate,
    interrupt: &Interrupt,
    on_answer: impl Fn(usize, &Response) + Sync,
) -> Answers {
    let calls = AtomicUsize::new(0);
    let group = interrupt.group();
    let numbered: Vec<_> = requests.iter().enumerate().collect();
    let (responses, outcome) = spread(&numbered, CALLS_AT_ONCE, &group, |&(number, request)| {
        let deadline = if number < EARLY_CALLS {
            deadline
        } else {
            clean.wait(&group)?
        };
        out_of_time(deadline)?;
        calls.fetch_add(1, Ordering::Relaxed);
        let answer = call(generator, request, left(deadline), &group)?;
        on_answer(number, &answer);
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
        hide_env: &[],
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
    use std::thread;

    use super::*;

    #[test]
    fn a_call_that_never_started_is_not_counted() {
        let generator = Generator {
            command: vec!["true".to_owned()],
            pass_env: Vec::new(),
            hide_env: None,
            timeout_secs: 1,
        };
        let answers = call_all(
            &generator,
            &[Vec::new()],
            Instant::now(),
            &Gate::default(),
            &Interrupt::default(),
        );
        assert_eq!(answers.calls, 0);
        assert!(answers.outcome.is_err());
    }

    #[test]
    fn gate_wakes_waiters_on_open_and_stops_on_interrupt() {
        let gate = Gate::default();
        let interrupt = Interrupt::default();
        let wanted = Instant::now() + Duration::from_secs(10);
        thread::scope(|scope| {
            let handle = scope.spawn(|| gate.wait(&interrupt));
            gate.open(wanted);
            gate.open(wanted + Duration::from_secs(5));
            assert_eq!(handle.join().unwrap().unwrap(), wanted);
        });

        let stopped = Gate::default();
        let cancelled = Interrupt::default();
        cancelled.cancel();
        assert!(stopped.wait(&cancelled).is_err());
    }

    #[test]
    fn answers_stream_to_the_callback_as_they_arrive() {
        let body = concat!(
            r#"{"schema":1,"generator":"g","#,
            r#""mutants":[{"file":"a","search":"x","replace":"y","rationale":"r"}]}"#,
        );
        let generator = Generator {
            command: vec!["/bin/echo".to_owned(), body.to_owned()],
            pass_env: Vec::new(),
            hide_env: None,
            timeout_secs: 5,
        };
        let seen = AtomicUsize::new(0);
        let answers = call_all_with(
            &generator,
            &[Vec::new(), Vec::new()],
            Instant::now() + Duration::from_secs(5),
            &Gate::default(),
            &Interrupt::default(),
            |_, answer| {
                assert_eq!(answer.mutants.len(), 1);
                seen.fetch_add(1, Ordering::Relaxed);
            },
        );
        assert!(answers.outcome.is_ok());
        assert_eq!((answers.calls, seen.into_inner()), (2, 2));
    }
}
