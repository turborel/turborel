//! \[DESIGN\] The memory a machine gives a process (RULES.md D3700). It is
//! the least of its container's limit (`contained`) and its physical
//! memory, so a virtual machine with no container follows its own memory,
//! and a container smaller than its machine follows the container. The
//! physical memory is `MemTotal` of `/proc/meminfo` on Linux, read each
//! time it is asked, and `hw.memsize` on macOS, asked of `sysctl` once, as
//! asking runs a program. Elsewhere it is not read, as no call of the
//! standard library gives it, and the container's limit alone stands.

use std::sync::OnceLock;

use super::{LimitSource, SOURCE_CONTAINER, SOURCE_MEMORY, contained, refused};
use crate::error::Result;

/// Linux's account of the machine's memory.
const MEMINFO: &str = "/proc/meminfo";
/// The line of `MEMINFO` that gives the physical memory.
const MEM_TOTAL: &str = "MemTotal:";
/// The unit `MEM_TOTAL` is given in. The kernel prints `kB` and means
/// kibibytes.
const KIB: usize = 1 << 10;
/// The program macOS reads a kernel value with.
const SYSCTL: &str = "sysctl";
/// `SYSCTL`'s arguments asking the physical memory in bytes, the value
/// alone.
const MEMSIZE: [&str; 2] = ["-n", "hw.memsize"];

/// \[DESIGN\] The memory limit of the machine the process runs on, the
/// least of its container's and its physical memory, shown as
/// `SOURCE_CONTAINER` or `SOURCE_MEMORY` as one or the other bounds it
/// (RULES.md D3700).
#[derive(Debug, Default)]
pub struct Machine {
    /// The physical memory off Linux, asked once.
    asked: OnceLock<Option<usize>>,
}

impl Machine {
    /// The machine's limit, read as it is asked.
    pub fn new() -> Machine {
        Machine::default()
    }

    /// The machine's physical memory in bytes, if it can be read here.
    fn physical(&self) -> Option<usize> {
        if cfg!(target_os = "linux") {
            return std::fs::read_to_string(MEMINFO).ok().and_then(|text| total_of(&text));
        }
        *self.asked.get_or_init(asked)
    }
}

impl LimitSource for Machine {
    fn limit(&self) -> Result<Option<usize>> {
        self.bound().map(|(limit, _)| limit)
    }

    fn kind(&self) -> &'static str {
        SOURCE_MEMORY
    }

    fn bound(&self) -> Result<(Option<usize>, &'static str)> {
        least_of(&contained(), self.physical())
    }

    fn stalled(&self) -> Option<u64> {
        super::pressure::stalled()
    }
}

/// The least of `container`'s limit and `physical`, with the word of the
/// one that bounds. The container's stands alone where the physical
/// memory cannot be read, and the physical memory where the container's
/// cannot.
///
/// # Errors
///
/// SQLCODE -900 if neither can be read.
fn least_of(container: &Result<Option<usize>>, physical: Option<usize>) -> Result<(Option<usize>, &'static str)> {
    let Ok(container) = *container else {
        let why = "neither the container's memory limit nor the machine's memory can be read on this system";
        return physical.map(|bytes| (Some(bytes), SOURCE_MEMORY)).ok_or_else(|| refused(why));
    };
    Ok(match (container, physical) {
        (Some(limit), Some(bytes)) => {
            if limit <= bytes {
                (Some(limit), SOURCE_CONTAINER)
            } else {
                (Some(bytes), SOURCE_MEMORY)
            }
        }
        (Some(limit), None) => (Some(limit), SOURCE_CONTAINER),
        (None, physical) => (physical, SOURCE_MEMORY),
    })
}

/// The physical memory `/proc/meminfo`'s text gives, in bytes, if it
/// says.
fn total_of(meminfo: &str) -> Option<usize> {
    let line = meminfo.lines().find_map(|l| l.strip_prefix(MEM_TOTAL))?;
    let kib: usize = line.split_whitespace().next()?.parse().ok()?;
    kib.checked_mul(KIB)
}

/// The physical memory macOS's `sysctl` gives, in bytes, or none
/// elsewhere or if it does not.
fn asked() -> Option<usize> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new(SYSCTL).args(MEMSIZE).output().ok()?;
    String::from_utf8(out.stdout).ok()?.trim().parse().ok()
}

// Unit tests of the machine's limit (RULES.md R-TEST-1).
#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{Code, SqlError};

    /// A container's refusal, as off Linux.
    fn unread() -> Result<Option<usize>> {
        Err(SqlError::new(Code::Unsupported, "no groups"))
    }

    /// Verifies: [DESIGN] RULES.md D3700. The machine's limit is the least
    /// of the container's and the physical memory, shown as the one that
    /// bounds, a container equal to the memory as the container. A
    /// container with no limit leaves the memory, and memory not read
    /// leaves the container. With the container not read the memory
    /// stands, and with neither read it is refused (SQLCODE -900).
    #[test]
    fn the_machine_s_limit_is_the_least_of_its_bounds() {
        let gib = 1_usize << 30_u32;
        assert_eq!(least_of(&Ok(Some(gib)), Some(8 * gib)).unwrap(), (Some(gib), SOURCE_CONTAINER), "a container in a large machine");
        assert_eq!(least_of(&Ok(Some(8 * gib)), Some(gib)).unwrap(), (Some(gib), SOURCE_MEMORY), "a container larger than its machine");
        assert_eq!(least_of(&Ok(Some(gib)), Some(gib)).unwrap(), (Some(gib), SOURCE_CONTAINER), "equal");
        assert_eq!(least_of(&Ok(None), Some(gib)).unwrap(), (Some(gib), SOURCE_MEMORY), "a virtual machine");
        assert_eq!(least_of(&Ok(Some(gib)), None).unwrap(), (Some(gib), SOURCE_CONTAINER), "memory not read");
        assert_eq!(least_of(&Ok(None), None).unwrap(), (None, SOURCE_MEMORY));
        assert_eq!(least_of(&unread(), Some(gib)).unwrap(), (Some(gib), SOURCE_MEMORY), "macOS");
        let refused = least_of(&unread(), None).unwrap_err();
        assert_eq!(refused.code, Code::Unsupported);
        assert!(refused.msg.contains("machine's memory") && refused.msg.contains("MEMORY.LIMIT_BYTES"), "{}", refused.msg);
    }

    /// Verifies: [DESIGN] RULES.md D3700. The physical memory is
    /// `MemTotal` of `/proc/meminfo`, in kibibytes, and none where the
    /// line is missing or says no number.
    #[test]
    fn the_physical_memory_is_read_of_meminfo() {
        let text = "MemFree:         1000 kB\nMemTotal:       16318412 kB\nMemAvailable:    2000 kB\n";
        assert_eq!(total_of(text), Some(16_318_412 * 1024));
        assert_eq!(total_of("MemFree: 1000 kB\n"), None);
        assert_eq!(total_of("MemTotal: many kB\n"), None);
    }

    /// Verifies: [DESIGN] RULES.md D3700. On Linux and macOS the machine
    /// gives a limit, at most its physical memory, shown as the container
    /// or the memory. Elsewhere it gives the container's refusal's kind.
    #[test]
    fn the_machine_gives_a_limit_where_memory_is_read() {
        let machine = Machine::new();
        assert_eq!(machine.kind(), SOURCE_MEMORY);
        let bound = machine.bound();
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            let (limit, kind) = bound.unwrap();
            assert!(limit.is_some_and(|l| l > 0) && [SOURCE_CONTAINER, SOURCE_MEMORY].contains(&kind), "{limit:?} {kind}");
            assert_eq!(machine.limit().unwrap(), limit);
        } else {
            assert_eq!(bound.unwrap_err().code, Code::Unsupported);
        }
    }
}
