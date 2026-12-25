use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, SendError, Sender, channel};
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc::UnboundedSender;

use super::{Job, Worker};
use crate::config::Action;
use crate::daemon::CloseOnPanic;
use crate::engine::Level;
use crate::overlay::{Event, Status};

/// How long anything that only asks another program may take.
pub const ANSWER_TIME: Duration = Duration::from_secs(2);
/// Ends the message when that time is over. The jobs that waited meanwhile are then dropped.
pub const NO_ANSWER: &str = "does not answer";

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
            let mut done = worker.perform(job, events);
            if let Err(problem) = &mut done
                && problem.ends_with(NO_ANSWER)
            {
                jobs.try_iter().for_each(|job| enqueue(&mut queue, job));
                *problem += &drop_waiting(&mut queue);
            }
            report(events, done);
        }
    }
}

/// Merges steps that wait behind a slow command, so the level keeps up with the finger. Steps that
/// turn back stay apart, because a limit reached on the way would not hold for their sum.
fn enqueue(queue: &mut VecDeque<Job>, job: Job) {
    let same_way = |step: i32, more: i32| (step < 0) == (more < 0);
    match (queue.back_mut(), &job) {
        (
            Some(Job::Adjust { level, percent }),
            Job::Adjust {
                level: same,
                percent: more,
            },
        ) if level == same && same_way(*percent, *more) => *percent += more,
        (Some(Job::Seek { seconds }), Job::Seek { seconds: more }) if same_way(*seconds, *more) => {
            *seconds += more;
        }
        _ => queue.push_back(job),
    }
}

/// What waited behind a stuck tool would come as a surprise now. Only a lock is never late. Returns
/// the end of the message.
fn drop_waiting(queue: &mut VecDeque<Job>) -> String {
    let mut dropped: Vec<String> = Vec::new();
    queue.retain(|job| {
        let name = match job {
            Job::Run {
                action: Action::LockScreen,
                ..
            } => return true,
            Job::Run { name, .. } => name,
            Job::Seek { .. } => "seek",
            Job::Adjust { level, .. } => match level {
                Level::Volume => "volume",
                Level::Brightness => "brightness",
            },
        };
        if !dropped.iter().any(|known| known == name) {
            dropped.push(name.into());
        }
        false
    });
    if dropped.is_empty() {
        String::new()
    } else {
        format!(", dropped {}", dropped.join(", "))
    }
}

pub fn report(events: &Events, done: Done) {
    if let Some(status) = done.unwrap_or_else(|problem| Some(Status::Failed(problem))) {
        let _ = events.unbounded_send(Event::Status(status));
    }
}

/// Another user may be at the touchpad, so only speakers and media work on a locked screen. Locking
/// always works, because the answer may be wrong. `why_not_usable` fails if it cannot tell.
pub fn check_session(
    action: &Action,
    why_not_usable: impl FnOnce() -> Result<Option<&'static str>, String>,
) -> Result<(), String> {
    let always_works = matches!(
        action,
        Action::Mute
            | Action::LockScreen
            | Action::PlayPause
            | Action::NextTrack
            | Action::PreviousTrack
    );
    if always_works {
        return Ok(());
    }
    why_not_usable()?.map_or(Ok(()), |problem| Err(problem.into()))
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
            volume(-3),
            brightness(4),
            brightness(-2),
            volume(5),
            play(),
            play(),
            volume(1),
            seek(5),
            seek(10),
            seek(-10),
        ] {
            enqueue(&mut queue, job);
        }
        assert_eq!(
            queue,
            [
                volume(3),
                volume(-4),
                brightness(4),
                brightness(-2),
                volume(5),
                play(),
                play(),
                volume(1),
                seek(15),
                seek(-10),
            ]
        );
    }
}
