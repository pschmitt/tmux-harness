//! Moving a window into another tmux session of the same server
//! (`move-window`). Window and pane ids survive it, so what the daemon knows
//! about a conversation stays with it.

use crate::run::{Tmux, failed};
use crate::tmux::{Placement, plan_window_swaps};

#[derive(Debug, PartialEq, Eq)]
pub enum MoveError {
    /// There is no such tmux session to move to.
    NoTarget(String),
    /// It would break something: the message says what.
    Refused(String),
    /// tmux did not do it.
    Failed(String),
}

/// A window as one tmux session holds it.
#[derive(Clone, Debug)]
struct Link {
    session: String,
    index: u32,
    window: String,
    active: bool,
    /// `#{session_group}`, empty outside a group.
    group: String,
    /// `#{session_name}`.
    name: String,
    /// A session of the web UI's terminals (`@harness_viewer`).
    viewer: bool,
    /// The session's `renumber-windows`.
    renumber: bool,
}

const FORMAT: &str = "#{session_id}\t#{window_index}\t#{window_id}\t#{window_active}\t#{@harness_viewer}\t#{renumber-windows}\t#{session_group}\t#{session_name}";

fn parse(text: &str) -> Option<Vec<Link>> {
    text.lines()
        .map(|line| {
            // The names last: they may hold anything but a tab
            let mut fields = line.splitn(8, '\t');
            Some(Link {
                session: fields.next()?.into(),
                index: fields.next()?.parse().ok()?,
                window: fields.next()?.into(),
                active: fields.next()? == "1",
                viewer: !fields.next()?.is_empty(),
                renumber: matches!(fields.next()?, "1" | "on"),
                group: fields.next()?.into(),
                name: fields.next()?.into(),
            })
        })
        .collect()
}

/// The single tmux command that takes `window` from session `from` to `to`:
/// it arrives behind the last window there, without becoming the current one,
/// and is then swapped to its place like any reorder.
fn plan(
    links: &[Link],
    from: &str,
    window: &str,
    to: &str,
    placement: &Placement,
    may_end: bool,
) -> Result<Vec<String>, MoveError> {
    let of = |session: &str| {
        let mut list: Vec<&Link> = links.iter().filter(|l| l.session == session).collect();
        list.sort_by_key(|l| l.index);
        list
    };
    let (source, target) = (of(from), of(to));
    let refused = |why: &str| Err(MoveError::Refused(why.into()));
    let Some(here) = source.iter().find(|l| l.window == window) else {
        return refused("the window is not in that tmux session anymore");
    };
    let Some(there) = target.first().filter(|l| !l.viewer) else {
        return Err(MoveError::NoTarget(format!("no tmux session {to}")));
    };
    if !here.group.is_empty() && here.group == there.group {
        return refused("the two tmux sessions are grouped: they show the same windows");
    }
    if target.iter().any(|l| l.window == window) {
        return refused("the window is linked into that tmux session already");
    }
    let last_one = source.len() == 1;
    // tmux ends a session with its last window, and detaches who looks at it. That of the
    // quick chats is only there for them.
    if last_one && !may_end {
        return refused("it is the last window of its tmux session, which tmux would close");
    }
    let last = target.last().map_or(0, |l| l.index);
    let mut order: Vec<String> = target.iter().map(|l| l.window.clone()).collect();
    order.push(window.into());
    let swaps = plan_window_swaps(&order, window, placement).map_err(MoveError::Refused)?;
    let mut args: Vec<String> = [
        "move-window".into(),
        "-d".into(),
        "-s".into(),
        format!("{from}:{window}"),
        "-t".into(),
        format!("{to}:{}", last.saturating_add(1)),
    ]
    .into();
    for (src, dst) in swaps {
        args.extend([";".into(), "swap-window".into(), "-s".into()]);
        args.extend([format!("{to}:{src}"), "-t".into(), format!("{to}:{dst}")]);
    }
    if let Some(active) = target.iter().find(|l| l.active) {
        args.extend([";".into(), "select-window".into(), "-t".into()]);
        args.push(format!("{to}:{}", active.window));
    }
    // With `-s`, tmux leaves the gap even where `renumber-windows` is on
    if here.renumber && !last_one {
        args.extend([";", "move-window", "-r", "-t"].map(String::from));
        args.push(format!("{from}:"));
    }
    Ok(args)
}

/// Who looks at the last window of `from` goes with it, and is not detached.
fn follow(from: &str, window: &str, to: &str) {
    let list = [
        "list-clients",
        "-t",
        from,
        "-F",
        "#{session_windows} #{window_id} #{client_name}",
    ];
    let Ok(out) = Tmux::query(list).interactive().run() else {
        return;
    };
    for line in out.stdout.lines() {
        if let [windows, shown, client] = line.splitn(3, ' ').collect::<Vec<_>>()[..]
            && windows == "1"
            && shown == window
        {
            let _ = Tmux::write(["switch-client", "-c", client, "-t", to]).run();
        }
    }
}

/// Moves `window` of the tmux session `from` into the tmux session `to` (ids,
/// `$N`), to `placement` among the windows there.
pub fn move_to_session(
    from: &str,
    window: &str,
    to: &str,
    placement: &Placement,
) -> Result<(), MoveError> {
    let out = Tmux::query(["list-windows", "-a", "-F", FORMAT])
        .interactive()
        .run()
        .map_err(|e| MoveError::Failed(format!("tmux list-windows failed: {e}")))?;
    let links = (!out.truncated)
        .then(|| parse(&out.stdout))
        .flatten()
        .ok_or_else(|| MoveError::Failed("tmux returned an invalid list of windows".into()))?;
    let may_end = links
        .iter()
        .any(|l| l.session == from && crate::quick::holds(&l.name));
    let args = plan(&links, from, window, to, placement, may_end)?;
    if may_end {
        follow(from, window, to);
    }
    Tmux::write(args.iter().map(String::as_str))
        .run()
        .map(drop)
        .map_err(|e| MoveError::Failed(failed("move-window", &e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links() -> Vec<Link> {
        parse(
            "$0\t0\t@0\t1\t\t0\t\ta\n$0\t1\t@1\t0\t\t0\t\ta\n$1\t2\t@2\t0\t\t0\t\tb\n\
             $1\t7\t@3\t1\t\t0\t\tb\n$2\t0\t@4\t1\t\t0\t\tc\n$3\t0\t@5\t1\t\t0\tg\td\n\
             $4\t0\t@5\t1\t\t0\tg\te\n$5\t0\t@0\t1\t1\t0\tweb\tf\n",
        )
        .unwrap()
    }

    fn planned(to: &str, placement: Placement) -> Result<String, MoveError> {
        plan(&links(), "$0", "@1", to, &placement, false).map(|args| args.join(" "))
    }

    #[test]
    fn behind_the_last_index_then_to_its_place() {
        assert_eq!(
            planned("$1", Placement::Index(usize::MAX)).unwrap(),
            "move-window -d -s $0:@1 -t $1:8 ; select-window -t $1:@3"
        );
        assert_eq!(
            planned("$1", Placement::Before("@3".into())).unwrap(),
            "move-window -d -s $0:@1 -t $1:8 ; swap-window -s $1:@1 -t $1:@3 ; select-window -t $1:@3"
        );
    }

    #[test]
    fn the_last_quick_chat_ends_its_session() {
        let mut links = links();
        links.iter_mut().for_each(|l| l.renumber = true);
        let args = plan(
            &links,
            "$2",
            "@4",
            "$1",
            &Placement::Index(usize::MAX),
            true,
        )
        .unwrap();
        // Nothing after it names the session, which is gone by then
        assert_eq!(
            args.join(" "),
            "move-window -d -s $2:@4 -t $1:8 ; select-window -t $1:@3"
        );
    }

    #[test]
    fn what_would_break_something_is_refused() {
        let end = || Placement::Index(usize::MAX);
        let refused = |r| matches!(r, Err(MoveError::Refused(_)));
        let no_target = |r| matches!(r, Err(MoveError::NoTarget(_)));
        // Gone, or a web terminal's session
        assert!(no_target(planned("$9", end())));
        assert!(no_target(planned("$5", end())));
        // The last window of its session
        assert!(refused(
            plan(&links(), "$2", "@4", "$1", &end(), false).map(|_| String::new())
        ));
        // Grouped with the target, linked there already, or not in the source
        for (from, window, to) in [("$3", "@5", "$4"), ("$0", "@9", "$1")] {
            let result = plan(&links(), from, window, to, &end(), false).map(|_| String::new());
            assert!(refused(result), "{from} {window} {to}");
        }
        let mut linked = links();
        linked.push(Link {
            session: "$1".into(),
            index: 9,
            window: "@1".into(),
            active: false,
            group: String::new(),
            name: String::new(),
            viewer: false,
            renumber: false,
        });
        assert!(refused(
            plan(&linked, "$0", "@1", "$1", &end(), false).map(|_| String::new())
        ));
        // With `renumber-windows`, the old session closes its gap
        let mut renumbered = links();
        renumbered.iter_mut().for_each(|l| l.renumber = true);
        let args = plan(&renumbered, "$0", "@1", "$1", &end(), false).unwrap();
        assert!(args.join(" ").ends_with("; move-window -r -t $0:"));
        // An anchor that is not there
        assert!(refused(planned("$1", Placement::Before("@0".into()))));
    }
}
