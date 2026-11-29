//! The Editor's commands (editor/commands.rs): the keys that run them, the person's own where
//! Settings › Shortcuts changed them, and the ids the Remote API's `editor.command` names them by.

use gpui_kit::Keystroke;

use crate::editor::commands::{COMMANDS, Cmd, command_for, default_keys, keys_in, reassign, set_chosen};

/// The keys chosen are the app's (one list for every window): tests that change them take turns.
static CHOOSING: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn choosing(keys: &[(&str, &str)]) -> std::sync::MutexGuard<'static, ()> {
    let turn = CHOOSING.lock().unwrap_or_else(|e| e.into_inner());
    set_chosen(keys.iter().map(|(id, k)| (id.to_string(), k.to_string())).collect());
    turn
}

/// The keys pressed, as GPUI reports them ("ctrl-alt-k", "cmd--").
fn press(keys: &str) -> Keystroke {
    Keystroke::parse(Box::leak(keys.to_string().into_boxed_str())).expect("keys")
}

#[test]
fn no_two_commands_come_with_the_same_keys() {
    let mut seen: Vec<(String, Cmd)> = Vec::new();
    for (cmd, ..) in COMMANDS {
        let keys = default_keys(*cmd);
        if keys.is_empty() {
            continue;
        }
        if let Some((_, other)) = seen.iter().find(|(k, _)| *k == keys) {
            panic!("{cmd:?} and {other:?} both come with {keys}");
        }
        seen.push((keys, *cmd));
    }
}

/// `editor.command` and the preferences name a command by its id: each finds its own.
#[test]
fn every_command_is_found_by_its_own_id() {
    for (cmd, id, ..) in COMMANDS {
        assert_eq!(Cmd::by_id(id), Some(*cmd), "{id}");
    }
}

#[test]
fn a_command_given_new_keys_answers_them_and_not_its_old_ones() {
    let _turn = choosing(&[("tool-select", "ctrl-alt-k")]);
    assert_eq!(command_for(&press("ctrl-alt-k")), Some(Cmd::SelectTool));
    assert_eq!(command_for(&press(&default_keys(Cmd::SelectTool))), None);
}

#[test]
fn a_command_whose_keys_were_taken_off_has_none() {
    let _turn = choosing(&[("tool-ripple", "")]);
    assert_eq!(command_for(&press(&default_keys(Cmd::RippleTool))), None);
    assert_eq!(command_for(&press(&default_keys(Cmd::RollTool))), Some(Cmd::RollTool), "the others keep theirs");
}

/// Zoom Out's key is the minus key itself (⌘−): read apart from the dashes between keys.
#[test]
fn zoom_out_answers_the_minus_key() {
    let _turn = choosing(&[]);
    assert_eq!(command_for(&press(&default_keys(Cmd::ZoomOut))), Some(Cmd::ZoomOut));
}

/// No two commands answer the same keys in `chosen`.
fn no_clash(chosen: &[(String, String)]) -> Result<(), String> {
    let mut seen: Vec<(String, Cmd)> = Vec::new();
    for (cmd, ..) in COMMANDS {
        let keys = keys_in(*cmd, chosen);
        if keys.is_empty() {
            continue;
        }
        if let Some((_, other)) = seen.iter().find(|(k, _)| *k == keys) {
            return Err(format!("{cmd:?} and {other:?} both answer {keys}"));
        }
        seen.push((keys, *cmd));
    }
    Ok(())
}

/// Keys another command had: it gives them up, and says so.
#[test]
fn keys_given_to_a_command_are_taken_from_the_one_that_had_them() {
    let ripple = default_keys(Cmd::RippleTool);

    let (chosen, gave) = reassign(&[], Cmd::SplitTool, Some(ripple.clone()));

    assert_eq!(keys_in(Cmd::SplitTool, &chosen), ripple);
    assert_eq!(keys_in(Cmd::RippleTool, &chosen), "", "the ripple tool has none now");
    assert_eq!(gave, Some((Cmd::RippleTool, ripple)));
    no_clash(&chosen).unwrap();
}

/// ↺: a command's own keys back, taken from a command given them meanwhile.
#[test]
fn restoring_a_commands_own_keys_takes_them_back_without_a_clash() {
    let split = default_keys(Cmd::Split);
    let (chosen, _) = reassign(&[], Cmd::SplitTool, Some(split.clone()));
    assert_eq!(keys_in(Cmd::Split, &chosen), "", "Split gave its keys to the split tool");

    let (chosen, gave) = reassign(&chosen, Cmd::Split, None);

    assert_eq!(keys_in(Cmd::Split, &chosen), split);
    assert_eq!(gave.map(|(c, _)| c), Some(Cmd::SplitTool));
    no_clash(&chosen).unwrap();
}

#[test]
fn keys_nobody_has_are_given_without_taking_any() {
    let (chosen, gave) = reassign(&[], Cmd::Freeze, Some("ctrl-alt-f".into()));

    assert_eq!(keys_in(Cmd::Freeze, &chosen), "ctrl-alt-f");
    assert_eq!(gave, None);
}
