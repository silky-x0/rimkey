use std::collections::VecDeque;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

use iced::futures::channel::mpsc::UnboundedSender;

use super::Job;
use crate::overlay::{Event, Status};

pub type Events = UnboundedSender<Event>;
/// `None` if the status comes later.
pub type Done = Result<Option<Status>, String>;

/// Runs jobs in order on their own thread until the sender is dropped. `prepare` runs there first.
pub fn start<P>(events: Events, prepare: impl FnOnce() -> P + Send + 'static) -> Sender<Job>
where
    P: FnMut(Job, &Events) -> Done,
{
    let (sender, jobs) = channel();
    thread::spawn(move || work(&jobs, &events, prepare()));
    sender
}

fn work(jobs: &Receiver<Job>, events: &Events, mut perform: impl FnMut(Job, &Events) -> Done) {
    let mut queue = VecDeque::new();
    while let Ok(job) = jobs.recv() {
        enqueue(&mut queue, job);
        loop {
            jobs.try_iter().for_each(|job| enqueue(&mut queue, job));
            let Some(job) = queue.pop_front() else {
                break;
            };
            report(events, perform(job, events));
        }
    }
}

/// Merges steps that wait behind a slow one, so the level keeps up with the finger.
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
