//! The workers of one run. Each has its own clone, and they share nothing they could break for each other.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Instant;

use crate::exec::Interrupt;
use crate::progress::say;
use crate::report::MutantResult;
use crate::stop::{Failure, Result, Stage, Stop};
use crate::worker::{Subject, Worker};

/// A mutant that is worth a test run.
pub struct Task {
    /// A reviewer accepted it, so it does not stop the run from passing.
    pub dismissed: bool,
    pub subject: usize,
    pub text: String,
    pub result: MutantResult,
}

pub struct Crew {
    pub workers: Vec<Worker>,
    /// Shared by the workers, so the first failure stops the others.
    pub interrupt: Interrupt,
    proved_together: bool,
    /// One failed test run is enough for a kill, because the run cannot pass any more.
    one_failure_is_enough: AtomicBool,
}

/// Keeps the first error. Later ones are only echoes of the cancellation.
#[derive(Default)]
struct FirstError(Mutex<Option<Stop>>);

impl FirstError {
    fn note(
        &self,
        error: Stop,
        interrupt: &Interrupt,
    ) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert(error);
        interrupt.cancel();
    }

    fn into_result(self) -> Result<()> {
        self.0
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner)
            .map_or(Ok(()), Err)
    }
}

/// Do both at the same time. The first failure stops the other side, and it is the one that is reported.
pub fn both(
    interrupt: &Interrupt,
    aside: impl FnOnce() -> Result<()> + Send,
    here: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let error = FirstError::default();
    let note = |result: Result<()>| {
        if let Err(stop) = result {
            error.note(stop, interrupt);
        }
    };
    thread::scope(|scope| {
        scope.spawn(|| note(aside()));
        note(here());
    });
    error.into_result()
}

/// Do every item with up to `threads` threads. The results keep the order of the items, and the first error stops the rest.
pub fn spread<I: Sync, O: Send>(
    items: &[I],
    threads: usize,
    interrupt: &Interrupt,
    work: impl Fn(&I) -> Result<O> + Sync,
) -> (Vec<O>, Result<()>) {
    let mut hands = vec![(); threads.min(items.len())];
    hand_out(&mut hands, items, interrupt, |(), item| work(item))
}

fn hand_out<W: Send, I: Sync, O: Send>(
    workers: &mut [W],
    items: &[I],
    interrupt: &Interrupt,
    work: impl Fn(&mut W, &I) -> Result<O> + Sync,
) -> (Vec<O>, Result<()>) {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    let error = FirstError::default();
    thread::scope(|scope| {
        for worker in workers {
            scope.spawn(|| {
                while !interrupt.is_set()
                    && let index = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(item) = items.get(index)
                {
                    match work(worker, item) {
                        Ok(output) => done
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push((index, output)),
                        Err(stop) => error.note(stop, interrupt),
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(PoisonError::into_inner);
    done.sort_by_key(|(index, _)| *index);
    (
        done.into_iter().map(|(_, output)| output).collect(),
        error.into_result().and_then(|()| not_stopped(interrupt)),
    )
}

/// A signal between two items reaches no command, so nothing else would report it.
fn not_stopped(interrupt: &Interrupt) -> Result<()> {
    if interrupt.is_set() {
        return Err(Failure::new(Stage::Interrupted, "stopped by a signal").into());
    }
    Ok(())
}

/// A clean failure in a parallel run has one more possible cause than usual.
pub fn explain(
    stop: Stop,
    jobs: usize,
) -> Stop {
    match stop {
        Stop::Failed(mut failure)
            if jobs > 1 && matches!(failure.stage, Stage::Baseline | Stage::Check) =>
        {
            failure.message.push_str(&format!(
                ". This happened with {jobs} jobs side by side, so try --jobs 1 if the tests share a port, a database or a \
                 fixed folder"
            ));
            Stop::Failed(failure)
        },
        other => other,
    }
}

impl Crew {
    pub fn new(
        first: Worker,
        interrupt: Interrupt,
        is_advice: bool,
    ) -> Self {
        Self {
            workers: vec![first],
            interrupt,
            proved_together: false,
            one_failure_is_enough: AtomicBool::new(is_advice),
        }
    }

    /// Run the same work in every clone at the same time.
    fn all(
        &mut self,
        work: impl Fn(u32, &mut Worker) -> Result<()> + Sync,
    ) -> Result<()> {
        let error = FirstError::default();
        let interrupt = &self.interrupt;
        thread::scope(|scope| {
            let (error, work) = (&error, &work);
            for (number, worker) in (0..).zip(&mut self.workers) {
                scope.spawn(move || {
                    if let Err(stop) = work(number, worker) {
                        error.note(stop, interrupt);
                    }
                });
            }
        });
        let jobs = self.workers.len();
        error.into_result().map_err(|stop| explain(stop, jobs))
    }

    /// Test every task and return the finished ones in order, also after an error.
    pub fn test(
        &mut self,
        subjects: &[Subject],
        tasks: &[Task],
    ) -> (Vec<Option<MutantResult>>, Result<()>) {
        let files: BTreeSet<usize> = tasks.iter().map(|task| task.subject).collect();
        let files: Vec<usize> = files.into_iter().collect();
        if let Err(stop) = self.prove_together(subjects, &files) {
            return (Vec::new(), Err(stop));
        }
        let order: Vec<usize> = (0..tasks.len()).collect();
        let once = &self.one_failure_is_enough;
        let done = AtomicUsize::new(0);
        let (finished, outcome) =
            hand_out(&mut self.workers, &order, &self.interrupt, |worker, &at| {
                let task = &tasks[at];
                let mut result = task.result.clone();
                let twice = !once.load(Ordering::Relaxed);
                worker.test(&subjects[task.subject], &task.text, twice, &mut result)?;
                if result.status.is_gap() && !task.dismissed {
                    once.store(true, Ordering::Relaxed);
                }
                let number = done.fetch_add(1, Ordering::Relaxed) + 1;
                say(&format!(
                    "mutant {number} of {}: {}",
                    tasks.len(),
                    result.in_short()
                ));
                Ok((at, result))
            });
        let mut results = vec![None; tasks.len()];
        for (at, result) in finished {
            results[at] = Some(result);
        }
        // What follows, such as the last clean run, needs clean files. After an error nothing follows.
        let outcome = outcome.and_then(|()| self.workers.iter_mut().try_for_each(Worker::clean));
        (results, outcome)
    }

    /// Clean tests that pass alone can still fail side by side, and every such failure would look like a kill.
    pub fn prove_together(
        &mut self,
        subjects: &[Subject],
        files: &[usize],
    ) -> Result<()> {
        if self.workers.len() == 1 || files.is_empty() {
            return Ok(());
        }
        let started = Instant::now();
        let before = self.workers[0].clock;
        let first = !std::mem::replace(&mut self.proved_together, true);
        self.all(|_, worker| {
            if first {
                worker.forget();
            }
            files
                .iter()
                .try_for_each(|&file| worker.prove(&subjects[file]))
        })?;
        // They ran at the same time, so the time counts once.
        let mut clock = before;
        clock.spend(started.elapsed());
        for worker in &mut self.workers {
            worker.clock = clock;
        }
        Ok(())
    }

    /// The clean runs before the mutants start together. These start one after another, like the mutants did, so the
    /// end of one test run also meets the beginning of another.
    pub fn confirm(
        &mut self,
        killed: &[&Subject],
    ) -> Result<()> {
        if !killed.is_empty() {
            say("testing the clean code again");
        }
        let jobs = u32::try_from(self.workers.len()).unwrap_or(u32::MAX);
        self.all(|number, worker| {
            worker.pause(worker.clean_time() * number / jobs);
            worker.confirm(killed.iter().copied())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_between_two_items_is_an_error() {
        let interrupt = Interrupt::default();
        let work = |&item: &u8| {
            interrupt.cancel();
            Ok(item)
        };
        let (done, outcome) = spread(&[1, 2], 1, &interrupt, work);
        assert_eq!(done, [1]);
        assert!(matches!(outcome, Err(Stop::Failed(f)) if f.stage == Stage::Interrupted));
    }

    #[test]
    fn results_keep_the_order_of_the_items() {
        let second_is_done = AtomicBool::new(false);
        let work = |&item: &u8| {
            while item == 1 && !second_is_done.load(Ordering::Relaxed) {
                thread::yield_now();
            }
            second_is_done.fetch_or(item == 2, Ordering::Relaxed);
            Ok(item)
        };
        let (done, _) = spread(&[1, 2], 2, &Interrupt::default(), work);
        assert_eq!(done, [1, 2]);
    }

    #[test]
    fn only_a_parallel_run_blames_the_jobs() {
        for (jobs, stage, hint) in [
            (1, Stage::Baseline, false),
            (2, Stage::Baseline, true),
            (2, Stage::Check, true),
            (2, Stage::Budget, false),
        ] {
            let Stop::Failed(failure) = explain(Failure::new(stage, "x").into(), jobs) else {
                panic!("a failure stays one");
            };
            assert_eq!(failure.message.contains("--jobs 1"), hint);
        }
    }
}
