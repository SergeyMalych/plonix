//! The "Star Plonix on GitHub" card.
//!
//! It is asked for once Plonix has had a chance to be useful: from the second
//! different day of use, right after the researcher gets something done (a
//! Bench send comes back, a finding or report is saved, an Access check
//! finishes). Never on first launch, never in the demo, never over a dialog,
//! the walkthrough or while typing. At most once a day. "Maybe later" asks
//! again a few days on, twice; "No thanks", "Already starred" or a star ends
//! it for good. The Feedback menu always has a "Star on GitHub" entry as well.
//!
//! Someone who already starred Plonix is not asked: when the GitHub CLI is
//! signed in on this computer, Plonix asks it once a day, just before the card
//! would show, whether this account starred the repository.
//!
//! Everything counted here stays in `star.json` in the Plonix folder. Nothing
//! is sent anywhere else.

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::paths::{Home, write_atomic};

/// Different days of use before the card may show.
const MIN_DAYS: u32 = 2;
/// "Maybe later" asks again after this many days.
const SNOOZE_DAYS: i64 = 5;
/// The third "Maybe later" is a no.
const MAX_SNOOZES: u32 = 3;
/// The card shows at most this many times, answered or not.
const MAX_SHOWN: u32 = 5;
const DAY_MS: i64 = 86_400_000;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct State {
    /// Day numbers (days since 1970, UTC).
    first_day: i64,
    last_day: i64,
    days: u32,
    moments: u32,
    shown: u32,
    shown_day: i64,
    snoozes: u32,
    snoozed_until: i64,
    /// Starred, or "No thanks": never asked again.
    done: bool,
    /// The day the GitHub CLI was last asked whether Plonix is starred.
    gh_day: i64,
}

/// What the window reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// A project window opened.
    Open,
    /// The researcher finished something worth having.
    Finished,
    /// A Bench send got a response.
    Sent,
    /// The window put the card on screen. Counted only then, so a card that
    /// was asked for but never got a quiet moment does not use up a day.
    Shown,
    Later,
    Never,
    Starred,
}

impl Event {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "open" => Self::Open,
            "finished" => Self::Finished,
            "sent" => Self::Sent,
            "shown" => Self::Shown,
            "later" => Self::Later,
            "never" => Self::Never,
            "starred" => Self::Starred,
            _ => return None,
        })
    }
}

fn path(home: &Home) -> std::path::PathBuf {
    home.root.join("star.json")
}

fn read(home: &Home) -> State {
    std::fs::read(path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// The day (days since 1970, UTC) Plonix was first used on this computer,
/// as far as the star card has counted: any project window that opened.
pub fn first_day(home: &Home) -> Option<i64> {
    Some(read(home).first_day).filter(|d| *d > 0)
}

static WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Records `event` and says whether the card should show now. Blocks for a
/// few seconds at most while the GitHub CLI answers.
pub fn note(home: &Home, event: Event) -> Result<bool> {
    note_with(home, event, starred_with_gh)
}

fn note_with(home: &Home, event: Event, starred: impl FnOnce() -> bool) -> Result<bool> {
    let _held = WRITE.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = read(home);
    let before = st.clone();
    let today = crate::model::now_ms() / DAY_MS;
    let mut ask = step(&mut st, event, today);
    if ask && st.gh_day != today {
        st.gh_day = today;
        if starred() {
            st.done = true;
            ask = false;
        }
    }
    if st != before {
        std::fs::create_dir_all(&home.root)?;
        write_atomic(&path(home), &serde_json::to_vec_pretty(&st)?)?;
    }
    Ok(ask)
}

const REPO: &str = "SergeyMalych/plonix";

/// Whether the GitHub CLI, signed in on this computer, says its account
/// starred Plonix. No CLI, not signed in, offline or slow: false.
fn starred_with_gh() -> bool {
    let Some(gh) = crate::program::locate_exe("gh") else { return false };
    let mut cmd = std::process::Command::new(gh);
    cmd.args(["api", &format!("user/starred/{REPO}"), "--silent"])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let Ok(mut child) = cmd.spawn() else { return false };
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match child.try_wait() {
            // 204 when starred; 404 (an error) when not.
            Ok(Some(status)) => return status.success(),
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

fn step(st: &mut State, event: Event, today: i64) -> bool {
    if st.last_day != today {
        st.days += 1;
        st.last_day = today;
        if st.first_day == 0 {
            st.first_day = today;
        }
    }
    let moment = match event {
        Event::Finished | Event::Sent => {
            st.moments += 1;
            true
        }
        Event::Open => false,
        Event::Shown => {
            st.shown += 1;
            st.shown_day = today;
            false
        }
        Event::Later => {
            st.snoozes += 1;
            st.snoozed_until = today + SNOOZE_DAYS;
            st.done |= st.snoozes >= MAX_SNOOZES;
            false
        }
        Event::Never | Event::Starred => {
            st.done = true;
            false
        }
    };
    moment && !st.done && st.days >= MIN_DAYS && today >= st.snoozed_until && st.shown_day != today && st.shown < MAX_SHOWN
}

#[cfg(test)]
mod tests {
    use super::*;

    fn days(st: &mut State, from: i64, n: i64) {
        for d in from..from + n {
            assert!(!step(st, Event::Open, d));
        }
    }

    /// Asks on `day` and, when asked, puts the card on screen.
    fn ask(st: &mut State, event: Event, day: i64) -> bool {
        let yes = step(st, event, day);
        if yes {
            step(st, Event::Shown, day);
        }
        yes
    }

    #[test]
    fn waits_for_the_second_day_and_something_done() {
        let mut st = State::default();
        days(&mut st, 100, 1);
        assert!(!ask(&mut st, Event::Finished, 100), "the first day is too early");
        assert!(!ask(&mut st, Event::Sent, 100));
        assert!(!step(&mut st, Event::Open, 101), "opening never asks");
        assert!(ask(&mut st, Event::Sent, 101), "a Bench send counts from day two");
        assert!(!ask(&mut st, Event::Finished, 101), "once a day at most");
    }

    #[test]
    fn a_card_that_never_got_on_screen_asks_again() {
        let mut st = State::default();
        days(&mut st, 100, 2);
        assert!(step(&mut st, Event::Sent, 101));
        assert!(step(&mut st, Event::Sent, 101), "not shown yet, so still asking");
        step(&mut st, Event::Shown, 101);
        assert!(!step(&mut st, Event::Sent, 101));
        assert_eq!(st.shown, 1);
    }

    #[test]
    fn later_snoozes_a_few_days_twice_then_stops() {
        let mut st = State::default();
        days(&mut st, 100, 2);
        assert!(ask(&mut st, Event::Finished, 101));
        step(&mut st, Event::Later, 101);
        assert!(!ask(&mut st, Event::Sent, 104), "snoozed");
        assert!(ask(&mut st, Event::Sent, 106));
        step(&mut st, Event::Later, 106);
        assert!(ask(&mut st, Event::Sent, 111));
        step(&mut st, Event::Later, 111);
        assert!(!ask(&mut st, Event::Sent, 200), "a third later is a no");
    }

    #[test]
    fn never_and_starred_end_it() {
        for end in [Event::Never, Event::Starred] {
            let mut st = State::default();
            days(&mut st, 100, 2);
            step(&mut st, end, 101);
            assert!(!ask(&mut st, Event::Finished, 101));
            assert!(!ask(&mut st, Event::Sent, 300));
        }
    }

    #[test]
    fn an_ignored_card_shows_five_times_at_most() {
        let mut st = State::default();
        days(&mut st, 100, 2);
        let shown = (101..130).filter(|d| ask(&mut st, Event::Sent, *d)).count();
        assert_eq!(shown, 5);
    }

    #[test]
    fn kept_in_the_plonix_folder() {
        let home = Home { root: tempfile::tempdir().unwrap().keep() };
        assert!(!note(&home, Event::Open).unwrap());
        assert_eq!(read(&home).days, 1);
        note(&home, Event::Never).unwrap();
        assert!(read(&home).done);
    }

    #[test]
    fn someone_who_starred_already_is_never_asked() {
        let home = Home { root: tempfile::tempdir().unwrap().keep() };
        let today = crate::model::now_ms() / DAY_MS;
        let st = State { first_day: today - 5, last_day: today - 1, days: 5, ..State::default() };
        std::fs::write(path(&home), serde_json::to_vec(&st).unwrap()).unwrap();
        assert!(!note_with(&home, Event::Sent, || true).unwrap());
        assert!(read(&home).done);
        assert!(!note_with(&home, Event::Sent, || panic!("asked only while the card would show")).unwrap());
    }

    #[test]
    fn not_starred_on_github_still_asks_and_checks_once_a_day() {
        let home = Home { root: tempfile::tempdir().unwrap().keep() };
        let today = crate::model::now_ms() / DAY_MS;
        let st = State { first_day: today - 5, last_day: today - 1, days: 5, ..State::default() };
        std::fs::write(path(&home), serde_json::to_vec(&st).unwrap()).unwrap();
        assert!(note_with(&home, Event::Sent, || false).unwrap());
        assert!(note_with(&home, Event::Sent, || panic!("once a day")).unwrap(), "not on screen yet");
    }
}
