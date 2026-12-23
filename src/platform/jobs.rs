use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SendError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use iced::futures::channel::mpsc::UnboundedSender;

use super::{Job, Worker};
use crate::config::Action;
use crate::daemon::CloseOnPanic;
use crate::engine::Level;
use crate::overlay::{Event, Status};

/// How long anything that only asks another program may take.
pub const ANSWER_TIME: Duration = Duration::from_secs(2);

pub type Events = UnboundedSender<Event>;
/// `None` if the status comes later or not at all.
pub type Done = Result<Option<Status>, String>;

/// Runs jobs on one thread per group, so that a stuck one holds up no other.
pub struct Actions {
    volume: Sender<Job>,
    brightness: Sender<Job>,
    media: Sender<Job>,
    others: Sender<Job>,
}

impl Actions {
    pub fn start(events: &Events) -> Self {
        let worker = || {
            let (sender, jobs) = channel();
            let events = events.clone();
            thread::spawn(move || {
                let _close = CloseOnPanic(events.clone());
                work(&jobs, &events);
            });
            sender
        };
        Self {
            volume: worker(),
            brightness: worker(),
            media: worker(),
            others: worker(),
        }
    }

    /// Fails if the thread for this job has died.
    pub fn run(&self, job: Job) -> Result<(), SendError<Job>> {
        let worker = match &job {
            Job::Adjust { level, .. } => match level {
                Level::Volume => &self.volume,
                Level::Brightness => &self.brightness,
            },
            Job::Seek { .. } => &self.media,
            Job::Run { action, .. } => match action {
                Action::Mute | Action::MicMute => &self.volume,
                Action::PlayPause | Action::NextTrack | Action::PreviousTrack => &self.media,
                _ => &self.others,
            },
        };
        worker.send(job)
    }
}

fn work(jobs: &Receiver<Job>, events: &Events) {
    let mut queue = VecDeque::new();
    let mut worker = Worker::default();
    while let Ok(job) = jobs.recv() {
        enqueue(&mut queue, job);
        loop {
            jobs.try_iter().for_each(|job| enqueue(&mut queue, job));
            let Some(job) = queue.pop_front() else {
                break;
            };
            let started = Instant::now();
            report(events, worker.perform(job, events));
            if started.elapsed() >= ANSWER_TIME {
                // What waited behind a stuck tool would come as a surprise now.
                queue.clear();
                jobs.try_iter().for_each(drop);
            }
        }
    }
}

/// Merges steps that wait behind a slow command, so the level keeps up with the finger.
fn enqueue(queue: &mut VecDeque<Job>, job: Job) {
    match (queue.back_mut(), &job) {
        (
            Some(Job::Adjust { level, percent }),
            Job::Adjust {
                level: same,
                percent: more,
            },
        ) if level == same => *percent += more,
        (Some(Job::Seek { seconds }), Job::Seek { seconds: more }) => *seconds += more,
        _ => queue.push_back(job),
    }
}

pub fn report(events: &Events, done: Done) {
    if let Some(status) = done.unwrap_or_else(|problem| Some(Status::Failed(problem))) {
        let _ = events.unbounded_send(Event::Status(status));
    }
}

/// Another user may be at the touchpad, so only sound and media work on a locked screen.
/// `why_not_usable` fails if it cannot tell.
pub fn check_session(
    action: &Action,
    why_not_usable: impl FnOnce() -> Result<Option<&'static str>, String>,
) -> Result<(), String> {
    let harmless_when_locked = matches!(
        action,
        Action::Mute
            | Action::MicMute
            | Action::PlayPause
            | Action::NextTrack
            | Action::PreviousTrack
    );
    if harmless_when_locked {
        return Ok(());
    }
    match why_not_usable() {
        Ok(None) => Ok(()),
        Ok(Some(problem)) => Err(problem.into()),
        // Better to lock once too often.
        Err(_) if *action == Action::LockScreen => Ok(()),
        Err(problem) => Err(problem),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Action;
    use crate::engine::Level;

    #[test]
    fn waiting_steps_merge_but_never_past_another_job() {
        let volume = |percent| Job::Adjust {
            level: Level::Volume,
            percent,
        };
        let brightness = |percent| Job::Adjust {
            level: Level::Brightness,
            percent,
        };
        let seek = |seconds| Job::Seek { seconds };
        let play = || Job::Run {
            name: "Play".into(),
            action: Action::PlayPause,
        };
        let mut queue = VecDeque::new();
        for job in [
            volume(1),
            volume(2),
            volume(-1),
            brightness(4),
            volume(5),
            play(),
            play(),
            volume(1),
            seek(5),
            seek(-10),
        ] {
            enqueue(&mut queue, job);
        }
        assert_eq!(
            queue,
            [
                volume(2),
                brightness(4),
                volume(5),
                play(),
                play(),
                volume(1),
                seek(-5),
            ]
        );
    }
}
