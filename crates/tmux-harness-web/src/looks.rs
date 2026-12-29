//! How a host is told apart at a glance: its icon and colour, from `--host-looks`.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Look {
    /// `#rrggbb` once read. In the file also what a shell prompt takes: one of
    /// the 256 terminal colours by its number, or of the 16 by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// One that the page knows by name, such as `laptop`, or a character of a Nerd Font.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

/// By the name of the host.
pub type Looks = HashMap<String, Look>;

pub fn read(path: &Path) -> Result<Looks, String> {
    let text = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn parse(text: &[u8]) -> Result<Looks, String> {
    let mut looks: Looks = serde_json::from_slice(text).map_err(|e| e.to_string())?;
    for (host, look) in &mut looks {
        if let Some(color) = &mut look.color {
            *color = hex(color).ok_or(format!("{host}: {color:?} is no colour"))?;
        }
        if let Some(icon) = &look.icon {
            let named = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-';
            if icon.is_empty() || (!icon.chars().all(named) && icon.chars().count() > 2) {
                return Err(format!(
                    "{host}: {icon:?} is neither a name nor a character"
                ));
            }
        }
    }
    Ok(looks)
}

const NAMES: [&str; 8] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
];

/// The first 16, which every terminal has its own of; these are xterm's.
const FIRST: [u32; 16] = [
    0x000000, 0xcd0000, 0x00cd00, 0xcdcd00, 0x0000ee, 0xcd00cd, 0x00cdcd, 0xe5e5e5, 0x7f7f7f,
    0xff0000, 0x00ff00, 0xffff00, 0x5c5cff, 0xff00ff, 0x00ffff, 0xffffff,
];

fn hex(color: &str) -> Option<String> {
    if let Some(digits) = color.strip_prefix('#') {
        let good = digits.len() == 6 && digits.chars().all(|c| c.is_ascii_hexdigit());
        return good.then(|| color.to_ascii_lowercase());
    }
    let index = match color.parse::<u8>() {
        Ok(index) => index,
        Err(_) => NAMES.iter().position(|name| *name == color)? as u8,
    };
    // The cube of 6 by 6 by 6, then the greys
    let step = |n: u32| if n == 0 { 0 } else { 55 + 40 * n };
    let rgb = match u32::from(index) {
        n @ 0..16 => FIRST[n as usize],
        n @ 16..232 => {
            let n = n - 16;
            step(n / 36) << 16 | step(n / 6 % 6) << 8 | step(n % 6)
        }
        n => (8 + 10 * (n - 232)) * 0x010101,
    };
    Some(format!("#{rgb:06x}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_colours_of_a_prompt() {
        for (given, wanted) in [
            ("#0B87CA", "#0b87ca"),
            ("magenta", "#cd00cd"),
            ("012", "#5c5cff"),
            ("059", "#5f5f5f"),
            ("129", "#af00ff"),
            ("199", "#ff00af"),
            ("246", "#949494"),
        ] {
            assert_eq!(hex(given).as_deref(), Some(wanted), "{given}");
        }
        for bad in ["", "#fff", "256", "-1", "pink", "red;x", "#00000g"] {
            assert_eq!(hex(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_file_of_looks() {
        let looks = parse(
            r#"{"desk":{"color":"199","icon":"laptop"},"nas":{"icon":"\uf0a0"},"x":{}}"#.as_bytes(),
        )
        .unwrap();
        let desk = serde_json::to_string(&looks["desk"]).unwrap();
        assert_eq!(desk, r##"{"color":"#ff00af","icon":"laptop"}"##);
        assert_eq!(looks["nas"].icon.as_deref(), Some("\u{f0a0}"));
        for bad in [
            r#"{"desk":{"color":"pink"}}"#,
            r#"{"desk":{"icon":"My Laptop"}}"#,
            r#"{"desk":{"icon":""}}"#,
            r#"{"desk":{"colour":"red"}}"#,
        ] {
            assert!(parse(bad.as_bytes()).is_err(), "{bad}");
        }
    }
}
