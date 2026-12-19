//! OSI-approved licence check over a subset of the SPDX licence list.
//!
//! The list is the OSI-approved SPDX identifiers that plugin authors realistically
//! use. A missing-but-OSI-approved id is a one-line addition here; anything not
//! OSI-approved (including "source available" licences) is refused.

/// OSI-approved SPDX licence identifiers (SPDX list 3.2x, `isOsiApproved: true`).
pub const OSI_APPROVED: &[&str] = &[
    "0BSD",
    "AFL-3.0",
    "AGPL-3.0-only",
    "AGPL-3.0-or-later",
    "Apache-2.0",
    "APSL-2.0",
    "Artistic-2.0",
    "BlueOak-1.0.0",
    "BSD-1-Clause",
    "BSD-2-Clause",
    "BSD-2-Clause-Patent",
    "BSD-3-Clause",
    "BSD-3-Clause-LBNL",
    "BSL-1.0",
    "CAL-1.0",
    "CDDL-1.0",
    "CECILL-2.1",
    "ECL-2.0",
    "EFL-2.0",
    "EPL-1.0",
    "EPL-2.0",
    "EUPL-1.1",
    "EUPL-1.2",
    "GPL-2.0-only",
    "GPL-2.0-or-later",
    "GPL-3.0-only",
    "GPL-3.0-or-later",
    "ISC",
    "LGPL-2.1-only",
    "LGPL-2.1-or-later",
    "LGPL-3.0-only",
    "LGPL-3.0-or-later",
    "LPL-1.02",
    "LPPL-1.3c",
    "MirOS",
    "MIT",
    "MIT-0",
    "MPL-1.1",
    "MPL-2.0",
    "MPL-2.0-no-copyleft-exception",
    "MS-PL",
    "MS-RL",
    "MulanPSL-2.0",
    "NCSA",
    "OFL-1.1",
    "OSL-3.0",
    "PostgreSQL",
    "Python-2.0",
    "QPL-1.0",
    "RPL-1.5",
    "UPL-1.0",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "Unlicense",
    "W3C",
    "Zlib",
    "ZPL-2.0",
    "ZPL-2.1",
];

/// SPDX exceptions accepted after `WITH`.
pub const EXCEPTIONS: &[&str] = &[
    "LLVM-exception",
    "Classpath-exception-2.0",
    "GCC-exception-3.1",
];

/// Deprecated ids people still write, with the id to use instead.
const DEPRECATED: &[(&str, &str)] = &[
    ("GPL-2.0", "GPL-2.0-only"),
    ("GPL-3.0", "GPL-3.0-only"),
    ("LGPL-2.1", "LGPL-2.1-only"),
    ("LGPL-3.0", "LGPL-3.0-only"),
    ("AGPL-3.0", "AGPL-3.0-only"),
    ("GPL-2.0+", "GPL-2.0-or-later"),
    ("GPL-3.0+", "GPL-3.0-or-later"),
];

pub fn is_osi_approved(id: &str) -> bool {
    OSI_APPROVED.contains(&id)
}

/// Check an SPDX expression such as `MIT OR Apache-2.0` or
/// `Apache-2.0 WITH LLVM-exception`. Every licence in it must be OSI-approved;
/// `LicenseRef-*` is refused.
pub fn check_expression(expr: &str) -> Result<(), String> {
    let tokens: Vec<&str> = expr
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return Err("license is empty".into());
    }
    let mut expect_license = true;
    let mut after_with = false;
    for t in tokens {
        if expect_license {
            if after_with {
                if !EXCEPTIONS.contains(&t) {
                    return Err(format!("`{t}` is not an accepted SPDX licence exception"));
                }
                after_with = false;
            } else if let Some((_, new)) = DEPRECATED.iter().find(|(old, _)| *old == t) {
                return Err(format!("`{t}` is a deprecated SPDX id; use `{new}`"));
            } else if !is_osi_approved(t) {
                return Err(format!(
                    "`{t}` is not an OSI-approved SPDX licence id (see https://opensource.org/licenses)"
                ));
            }
            expect_license = false;
        } else {
            match t {
                "OR" | "AND" => expect_license = true,
                "WITH" => {
                    expect_license = true;
                    after_with = true;
                }
                _ => return Err(format!("unexpected `{t}` in licence expression `{expr}`")),
            }
        }
    }
    if expect_license {
        return Err(format!("licence expression `{expr}` is incomplete"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expressions() {
        for ok in [
            "MIT",
            "MIT OR Apache-2.0",
            "(MIT OR Apache-2.0) AND BSD-3-Clause",
            "Apache-2.0 WITH LLVM-exception",
        ] {
            assert!(check_expression(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "Proprietary",
            "BUSL-1.1",
            "SSPL-1.0",
            "MIT OR",
            "GPL-3.0",
            "LicenseRef-x",
            "MIT WITH Foo",
            "MIT XOR ISC",
        ] {
            assert!(check_expression(bad).is_err(), "{bad}");
        }
    }
}
