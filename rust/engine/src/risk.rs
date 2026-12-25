//! Plays the job out many times, with tasks taking a bit less or more than planned, to see
//! how likely each finish date is.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::{Error, Project, Task, Time, schedule};

pub struct Risk {
    /// When the job finished in each try, earliest first.
    pub finishes: Vec<Time>,
    /// In how many of the tries each task was critical, in the order of the list.
    pub critical: Vec<u32>,
    /// The finish if everything takes exactly as long as planned.
    pub planned: Time,
}

impl Risk {
    /// The date that this share of the tries (0 to 1) met.
    pub fn date_with_chance(&self, share: f64) -> Time {
        let place = (share * self.finishes.len() as f64).ceil() as usize;
        self.finishes[place.clamp(1, self.finishes.len()) - 1]
    }
    /// The share of tries (0 to 1) that finished by then.
    pub fn chance_by(&self, time: Time) -> f64 {
        self.finishes.partition_point(|f| *f <= time) as f64 / self.finishes.len() as f64
    }
}

/// Repeatable random numbers, so that the same job always gives the same answer.
struct Random(u64);
impl Random {
    /// At least 0 and below 1.
    fn share(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Most often near `likely`, never outside the other two (a triangular distribution).
    fn between(&mut self, best: f64, likely: f64, worst: f64) -> f64 {
        let width = worst - best;
        if width <= 0.0 {
            return likely;
        }
        let (u, middle) = (self.share(), (likely - best) / width);
        if u < middle {
            best + (u * width * (likely - best)).sqrt()
        } else {
            worst - ((1.0 - u) * width * (worst - likely)).sqrt()
        }
    }
}

/// The shortest and longest a task could take, in minutes, always around its duration.
pub fn range(project: &Project, task: &Task) -> (u32, u32) {
    let part = |percent: u16| (task.duration as f64 * percent as f64 / 100.0).round() as u32;
    let (best, worst) = task.range.unwrap_or((part(project.guess.0), part(project.guess.1)));
    (best.min(task.duration), worst.max(task.duration))
}

/// Tries the job up to `tries` times, or fewer if `limit` is up. `None` if it was stopped.
pub fn simulate(
    project: &Project,
    tries: usize,
    limit: Duration,
    stop: &AtomicBool,
) -> Result<Option<Risk>, Error> {
    let planned = schedule(project)?.finish;
    let began = Instant::now();
    let one = |number: usize| -> Result<(Time, Vec<bool>), Error> {
        let mut random = Random(number as u64 * 7919 + 1);
        let mut p = project.clone();
        for t in p.tasks.iter_mut().filter(|t| t.progress.percent < 100 && t.duration > 0) {
            let (best, worst) = range(project, t);
            let length = random.between(best as f64, t.duration as f64, worst as f64);
            t.duration = (length.round() as u32).max(1); // 0 would turn it into a milestone
        }
        let s = schedule(&p)?;
        Ok((s.finish, p.tasks.iter().map(|t| s.tasks[&t.id].critical).collect()))
    };
    // Two at a time, which leaves room for everything else the computer is doing.
    let parts = std::thread::scope(|scope| {
        let work = |first: usize| {
            let one = &one;
            scope.spawn(move || {
                let mut done = vec![];
                for number in (first..tries).step_by(2) {
                    if stop.load(Ordering::Relaxed) || (began.elapsed() > limit && done.len() >= 20) {
                        break;
                    }
                    done.push(one(number)?);
                }
                Ok(done)
            })
        };
        [work(0), work(1)].map(|t| t.join().expect("the sums do not panic"))
    });
    if stop.load(Ordering::Relaxed) {
        return Ok(None);
    }
    let mut risk = Risk { finishes: vec![], critical: vec![0; project.tasks.len()], planned };
    for part in parts {
        for (finish, critical) in part? {
            risk.finishes.push(finish);
            for (count, was) in risk.critical.iter_mut().zip(critical) {
                *count += was as u32;
            }
        }
    }
    risk.finishes.sort();
    Ok(Some(risk))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_lengths_follow_the_triangle() {
        let mut r = Random(1);
        let mut all: Vec<f64> = (0..20_000).map(|_| r.between(80.0, 100.0, 160.0)).collect();
        all.sort_by(f64::total_cmp);
        assert!(all[0] >= 80.0 && all[19_999] <= 160.0);
        let mean = all.iter().sum::<f64>() / 20_000.0;
        assert!((mean - (80.0 + 100.0 + 160.0) / 3.0).abs() < 0.5, "{mean}");
        // Half of a triangle's area is at worst - sqrt(width * (worst - likely) / 2).
        let half = 160.0 - (80.0_f64 * 60.0 / 2.0).sqrt();
        assert!((all[10_000] - half).abs() < 0.7, "{} {half}", all[10_000]);
        assert_eq!(r.between(5.0, 5.0, 5.0), 5.0);
    }
}
