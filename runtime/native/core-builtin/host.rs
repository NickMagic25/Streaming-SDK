//! GameStream host policy. Only command names, counts and anonymous
//! comparisons cross the boundary. The broker retains every argument,
//! paired identity, credential, application title and network connection.

pub const COMMAND: u8 = 1;
pub const ACTION: u8 = 2;
pub const SELECT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Calibration,
    Operation,
    Transfer,
    Status,
    Connectivity,
    Sleep,
    Probe,
    PairUi,
    PairPinned,
    PairPin,
    Quit,
    QuitSelected,
    Apps,
    Cover,
    CoverSelected,
    Library { header: bool, metadata: bool },
    List,
    ResumeStatus,
    Discover,
}

// Return a table index, never a command line. The broker checks that
// the selected action belongs to the original user request before use.
const COMMANDS: &[(&str, u8, Command)] = &[
    ("ui-calibration-v1", 5, Command::Calibration),
    ("ui-calibration-v1", 6, Command::Calibration),
    ("ui-calibration-v1", 7, Command::Calibration),
    ("ui-operation-v1", 2, Command::Operation),
    ("ui-transfer-v1", 2, Command::Transfer),
    ("ui-status-v1", 1, Command::Status),
    ("test-network", 1, Command::Connectivity),
    ("sleep", 2, Command::Sleep),
    ("probe", 1, Command::Probe),
    ("ui-pair-v1", 1, Command::PairUi),
    ("pair", 3, Command::PairPinned),
    ("pair", 1, Command::PairPin),
    ("quit", 1, Command::Quit),
    ("ui-quit-session-v1", 3, Command::QuitSelected),
    ("ui-quit-session-v1", 5, Command::QuitSelected),
    ("list-apps", 1, Command::Apps),
    ("ui-cover-v2", 3, Command::CoverSelected),
    ("ui-cover-v1", 2, Command::Cover),
    (
        "ui-library-v1",
        1,
        Command::Library {
            header: false,
            metadata: false,
        },
    ),
    (
        "ui-library-v2",
        1,
        Command::Library {
            header: true,
            metadata: false,
        },
    ),
    (
        "ui-library-v3",
        1,
        Command::Library {
            header: true,
            metadata: true,
        },
    ),
    ("list", 1, Command::List),
    ("resume-status", 1, Command::ResumeStatus),
    ("discover", 0, Command::Discover),
];

pub fn known_command(verb: &str) -> bool {
    COMMANDS.iter().any(|(name, _, _)| *name == verb)
}

pub fn resolve(verb: &str, arity: u8, reply: &[u8]) -> Option<Command> {
    let [index] = reply else { return None };
    let &(allowed, count, command) = COMMANDS.get(usize::from(*index))?;
    (verb == allowed && arity == count).then_some(command)
}

pub const IDLE: u8 = 0;
pub const RUNNING: u8 = 1;
pub const UNCLEAR: u8 = 2;
pub const AUTO: u8 = 0;
pub const LAUNCH: u8 = 1;
pub const RESUME: u8 = 2;
pub const RESUME_PAIRED: u8 = 3;
pub const DECLINE: u8 = 4;

pub const ABSENT: u32 = u32::MAX;
pub const AMBIGUOUS: u32 = u32::MAX - 1;

pub fn request(input: &[u8]) -> Option<Vec<u8>> {
    match input {
        [COMMAND, count, verb @ ..] => {
            let route = COMMANDS
                .iter()
                .position(|(name, arity, _)| name.as_bytes() == verb && count == arity);
            Some(vec![route.map_or(u8::MAX, |index| index as u8)])
        }
        [
            ACTION,
            state @ IDLE..=UNCLEAR,
            same @ 0..=1,
            paired @ 0..=1,
            intent @ AUTO..=RESUME,
        ] => {
            let action = match (*state, *same, *intent) {
                (IDLE, 0, AUTO | LAUNCH) => LAUNCH,
                (RUNNING, 1, AUTO | RESUME) if *paired == 1 => RESUME_PAIRED,
                (RUNNING, 1, AUTO | RESUME) => RESUME,
                _ => DECLINE,
            };
            Some(vec![action])
        }
        [SELECT, flags @ ..] if flags.len() < AMBIGUOUS as usize => {
            let mut selected = ABSENT;
            for (index, flag) in flags.iter().enumerate() {
                match flag {
                    0 => (),
                    1 if selected == ABSENT => selected = index as u32,
                    1 => selected = AMBIGUOUS,
                    _ => return None,
                }
            }
            Some(selected.to_le_bytes().to_vec())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn operations_cannot_be_redirected() {
        for &(verb, count, command) in COMMANDS {
            assert!(known_command(verb));
            let reply = request(&[&[COMMAND, count], verb.as_bytes()].concat()).unwrap();
            assert_eq!(resolve(verb, count, &reply), Some(command));
            assert_eq!(resolve(verb, count + 1, &reply), None);
            assert_eq!(resolve("authorize", count, &reply), None);
        }
        assert!(!known_command("authorize"));
        assert_eq!(resolve("probe", 1, &[]), None);
        let quit = request(&[&[COMMAND, 1], b"quit".as_slice()].concat()).unwrap();
        assert_eq!(resolve("probe", 1, &quit), None);
    }

    #[test]
    fn selection_rejects_changed_activity_and_ambiguous_apps() {
        let action = |state, same, paired, intent| {
            request(&[ACTION, state, same, paired, intent]).unwrap()[0]
        };
        assert_eq!(action(IDLE, 0, 0, AUTO), LAUNCH);
        assert_eq!(action(IDLE, 0, 1, RESUME), DECLINE);
        assert_eq!(action(RUNNING, 1, 1, RESUME), RESUME_PAIRED);
        assert_eq!(action(RUNNING, 1, 0, AUTO), RESUME);
        assert_eq!(action(RUNNING, 1, 0, LAUNCH), DECLINE);
        assert_eq!(action(RUNNING, 0, 0, AUTO), DECLINE);
        assert_eq!(action(UNCLEAR, 1, 1, AUTO), DECLINE);
        assert_eq!(request(&[SELECT]).unwrap(), ABSENT.to_le_bytes());
        assert_eq!(request(&[SELECT, 0, 1, 0]).unwrap(), 1u32.to_le_bytes());
        assert_eq!(request(&[SELECT, 1, 1]).unwrap(), AMBIGUOUS.to_le_bytes());
        assert_eq!(request(&[SELECT, 0, 2]), None);
    }
}
