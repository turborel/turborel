//! \[TOOL\] The plans the simulator's sweeps run (RULES.md D57, R-TEST-5),
//! each named. The tests of `turborel-replication` run a bounded number
//! of seeds of each, so `verify` stays quick. `cargo xtask simulate` runs
//! as many as asked. Each runs a group through faults at random. Frames
//! are delayed, lost, duplicated and reordered. There are partitions,
//! crashes and restarts, and slow disks that lose writes not yet durable
//! and fail. Journals are lost. Some plans keep little of the log, so
//! replicas fetch state. One reconfigures the group, with spares joining
//! as members leave. One fills the disks of a minority a while, and their
//! replicas are started again in place. One hands the primacy over to a
//! member at random, through partitions and crashes. One seeds members
//! whose journals were lost from a backup of the group, as hand-overs go on.
//! One makes each member crashed again at a new address, the others' links
//! to it lost until each is made again. One stalls the whole group, as a
//! process frozen or starved of a processor, and nothing else. Two turn
//! disks slow for several view timeouts, each sync waiting as long, one
//! with nothing else and one through the faults of `three`.
//! One reads spread over the members beside the writers, through the faults
//! of real databases. One crashes the whole group at once, real databases
//! keeping little of the log.

use super::{Faults, Plan, Weather};

/// A plan's name, and what makes it.
pub type Named = (&'static str, fn() -> Plan);

/// A plan by name, as `cargo xtask simulate --plan NAME` picks it.
pub const PLANS: [Named; 16] = [
    ("three", three),
    ("five", five),
    ("storm", storm),
    ("retaining", retaining),
    ("losing", losing),
    ("databases", databases),
    ("reconfiguring", reconfiguring),
    ("filling", filling),
    ("handing", handing),
    ("seeding", seeding),
    ("moving", moving),
    ("spreading", spreading),
    ("stalling", stalling),
    ("slowing", slowing),
    ("slowing-storm", slowing_storm),
    ("whole", whole),
];

/// The plan named `name`, if one is.
pub fn named(name: &str) -> Option<Plan> {
    PLANS.iter().find(|(known, _)| *known == name).map(|(_, plan)| plan())
}

/// A run of `replicas` replicas, with 3000 moments of faults and 2000
/// calm. A record is appended at one moment in ten, and a replica ticks
/// every 5. Of the frames, 5 % are lost, 2 % delivered twice and 1 % held
/// up to 300 moments. The rest take up to 10. A partition begins at 3
/// moments in a thousand and stands up to 400. A replica crashes at 4 in a
/// thousand and stays down up to 60. A disk fails on 2 writes in a
/// thousand, and a write takes up to 6 moments.
fn of(replicas: u32) -> Plan {
    let weather = Weather { drop: 50, duplicate: 20, delay: 10, late: 10, late_delay: 300 };
    let faults = Faults {
        weather,
        partition: 3,
        partition_moments: 400,
        crash: 4,
        down_moments: 60,
        disk_error: 2,
        lose_journal: 0,
        seed: 0,
        write_moments: 6,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan {
        replicas,
        spares: 0,
        faulty: 3000,
        calm: 2000,
        append: 100,
        tick_moments: 5,
        retain_bytes: u64::MAX,
        faults,
        spread: 0,
        plain: 0,
    }
}

/// A group of three.
pub fn three() -> Plan {
    of(3)
}

/// A group of five, whose quorums are three.
pub fn five() -> Plan {
    of(5)
}

/// A group of three through storms. A quarter of frames are lost and a
/// tenth delivered twice. Partitions and crashes come two to three times
/// as often, and a disk fails on one write in a hundred.
pub fn storm() -> Plan {
    let mut storm = of(3);
    storm.faults = Faults {
        weather: Weather { drop: 250, duplicate: 100, delay: 30, late: 30, late_delay: 500 },
        partition: 10,
        partition_moments: 300,
        crash: 8,
        down_moments: 100,
        disk_error: 10,
        lose_journal: 0,
        seed: 0,
        write_moments: 20,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    storm
}

/// Three replicas whose logs keep 200 bytes, crashing at 6 moments in a
/// thousand and down up to 400. A replica down a while is behind what
/// the others retain, and fetches the state.
pub fn retaining() -> Plan {
    let weather = Weather { drop: 20, duplicate: 10, delay: 5, late: 5, late_delay: 100 };
    let faults = Faults {
        weather,
        partition: 2,
        partition_moments: 300,
        crash: 6,
        down_moments: 400,
        disk_error: 0,
        lose_journal: 0,
        seed: 0,
        write_moments: 3,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan { replicas: 3, spares: 0, faulty: 3000, calm: 3000, append: 300, tick_moments: 5, retain_bytes: 200, faults, spread: 0, plain: 0 }
}

/// Three replicas keeping 200 bytes of the log, crashing often, half of
/// the crashes losing the journal.
pub fn losing() -> Plan {
    let weather = Weather { drop: 20, duplicate: 10, delay: 5, late: 5, late_delay: 100 };
    let faults = Faults {
        weather,
        partition: 2,
        partition_moments: 200,
        crash: 6,
        down_moments: 100,
        disk_error: 0,
        lose_journal: 500,
        seed: 0,
        write_moments: 3,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan { replicas: 3, spares: 0, faulty: 3000, calm: 3000, append: 300, tick_moments: 5, retain_bytes: 200, faults, spread: 0, plain: 0 }
}

/// Three replicas with real databases, with 2000 moments of faults and
/// 2000 calm. The primary's database acts at one moment in five. The
/// faults are those of `three`, but a journal is lost at one crash in
/// four, and the log keeps 4096 bytes.
pub fn databases() -> Plan {
    let weather = Weather { drop: 50, duplicate: 20, delay: 10, late: 10, late_delay: 300 };
    let faults = Faults {
        weather,
        partition: 3,
        partition_moments: 400,
        crash: 4,
        down_moments: 60,
        disk_error: 2,
        lose_journal: 250,
        seed: 0,
        write_moments: 6,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 0,
        full_moments: 1,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan { replicas: 3, spares: 0, faulty: 2000, calm: 2000, append: 200, tick_moments: 5, retain_bytes: 4096, faults, spread: 0, plain: 0 }
}

/// Three replicas and four spares, through the faults of `three` but
/// with journals lost at one crash in four, and the log keeping 300 bytes.
/// The primary's database is asked a reconfiguration at 3 moments in a
/// thousand while a spare waits. A spare joins and a member leaves, so the
/// group of three moves over the seven nodes. New members recover from
/// the group, and fetch the state when behind what it keeps.
pub fn reconfiguring() -> Plan {
    let mut plan = of(3);
    plan.spares = 4;
    plan.retain_bytes = 300;
    plan.faults.lose_journal = 250;
    plan.faults.reconfigure = 3;
    plan
}

/// Five replicas whose disks fill, as in the issue that brought it
/// (RULES.md D1429): 2000 moments of faults, 2500 calm; the primary's
/// database acting at one moment in ten. A member's disk fills at 3
/// moments in a thousand, while fewer than half the members' are full,
/// and stays full up to 500 moments, its replica started again in place
/// meanwhile. Of the frames, 2 % are lost and 1 % delivered twice; no
/// partition, crash or failing disk.
pub fn filling() -> Plan {
    let weather = Weather { drop: 20, duplicate: 10, delay: 5, late: 0, late_delay: 1 };
    let faults = Faults {
        weather,
        partition: 0,
        partition_moments: 1,
        crash: 0,
        down_moments: 1,
        disk_error: 0,
        lose_journal: 0,
        seed: 0,
        write_moments: 4,
        reconfigure: 0,
        hand_over: 0,
        disk_full: 3,
        full_moments: 500,
        moved: 0,
        stall: 0,
        stall_moments: 1,
        slow_sync: 0,
        slow_moments: 1,
        deaf: 0,
        deaf_moments: 1,
        whole: 0,
        parting: (0, 0),
    };
    Plan {
        replicas: 5,
        spares: 0,
        faulty: 2000,
        calm: 2500,
        append: 100,
        tick_moments: 5,
        retain_bytes: u64::MAX,
        faults,
        spread: 0,
        plain: 0,
    }
}

/// Three replicas with the faults of `databases`, whose primary is asked
/// to hand its primacy to a member at random at 5 moments in a thousand
/// (RULES.md D1490). The member may be the primary, or behind, and the
/// hand-over is refused. Partitions and crashes meet hand-overs midway.
pub fn handing() -> Plan {
    let mut plan = databases();
    plan.faults.hand_over = 5;
    plan
}

/// The faults of `losing`, half of the journals lost seeded instead with
/// the group's first records committed, as a member seeded from a backup
/// and the archive is (RULES.md D1492). The primary is asked to hand its
/// primacy over at 3 moments in a thousand. A seed the primary's log
/// reaches takes the rest of the log, and one it does not reach fetches
/// the state.
pub fn seeding() -> Plan {
    let mut plan = losing();
    plan.faults.seed = 500;
    plan.faults.hand_over = 3;
    plan
}

/// \[DESIGN\] The faults of `databases`, but no journal lost, replicas
/// crashed at 6 moments in a thousand and down up to 300, the whole
/// group crashed at once at 2 moments in a thousand, each replica losing
/// the writes its disk had not made durable, and the log keeping 256
/// bytes. So replicas behind fetch the state of others, and replicas
/// started again find checkpoints that differ from each other's (RULES.md
/// D3803). The group must serve again after each, holding every record it
/// committed.
pub fn whole() -> Plan {
    let mut plan = databases();
    plan.faults.lose_journal = 0;
    plan.faults.crash = 6;
    plan.faults.down_moments = 300;
    plan.faults.whole = 2;
    plan.retain_bytes = 256;
    plan
}

/// \[EXTENSION\] The faults of `databases`, a reader on the primary's
/// database reading spread over the members at 20 moments in a thousand,
/// beside the writers (RULES.md D1511 to D1519). Each member it asks may be
/// behind, cut off, declining, failing a morsel or lost midway.
pub fn spreading() -> Plan {
    let mut plan = databases();
    plan.spread = 20;
    plan
}

/// The faults of `three`, crashes twice as often, each replica crashed
/// made again at a new address, its old one dropping every packet (RULES.md
/// D1621). The others' links to it are lost until each is found dead and
/// made again, as the server's transport does it.
pub fn moving() -> Plan {
    let mut plan = of(3);
    plan.faults.crash = 8;
    plan.faults.moved = 1000;
    plan
}

/// Three replicas whose whole group stalls at 3 moments in a thousand, for
/// up to 150 moments, three view timeouts, as a process frozen or starved
/// of a processor does (RULES.md D1624). Frames take up to 10 moments, and
/// none is lost. There is no partition, crash or failing disk, so the
/// group is healthy but slow, and no stall is its primary's silence.
pub fn stalling() -> Plan {
    let mut plan = of(3);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.crash, plan.faults.disk_error) = (0, 0, 0);
    (plan.faults.stall, plan.faults.stall_moments) = (3, 150);
    plan
}

/// Three replicas whose disks turn slow on 5 journal writes in a thousand,
/// for up to 150 moments, three view timeouts. Each write is durable only
/// once the disk is quick again, and each sync of the journal waits as long,
/// holding the job that waits on it (RULES.md D1635). Frames take up to 10
/// moments, and none is lost. There is no partition, crash or failing disk,
/// so the group is healthy but its disks slow, and a primary whose disk is
/// slow still sends its heartbeats.
pub fn slowing() -> Plan {
    let mut plan = of(3);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.crash, plan.faults.disk_error) = (0, 0, 0);
    (plan.faults.slow_sync, plan.faults.slow_moments) = (5, 150);
    plan
}

/// The faults of `three`, and disks turning slow as in `slowing`. Writes
/// not yet durable on a slow disk are lost in a crash.
pub fn slowing_storm() -> Plan {
    let mut plan = three();
    (plan.faults.slow_sync, plan.faults.slow_moments) = (5, 150);
    plan
}

/// Three replicas through the faults of `three`, the last `elders` of them
/// speaking none of the links' capabilities, as members of a build without
/// them (RULES.md D1682). With one plain, the two others ask each other
/// before a view change and count it willing. With two, the one left asks
/// none, and the plain ones change views by their own timers.
pub fn mixed(elders: u32) -> Plan {
    let mut plan = of(3);
    plan.plain = elders;
    plan
}

/// Three replicas of which the last `elders` speak none of the links'
/// capabilities, whose members crash at 4 moments in a thousand, the
/// primary among them, and nothing else goes wrong (RULES.md D1682).
/// Frames take up to 10 moments, and none is lost. A view change follows a
/// primary's crash, and the others count a plain member willing.
pub fn lapsing(elders: u32) -> Plan {
    let mut plan = of(3);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.disk_error) = (0, 0);
    plan.plain = elders;
    plan
}

/// Three replicas of which the last `elders` speak none of the links'
/// capabilities, one member at a time deaf at 2 moments in a thousand, for
/// up to 300 moments, six view timeouts, so a deaf backup times out and
/// asks again and again (RULES.md D1620, D1682). Frames take up to 10
/// moments, and none is lost. There is no partition, crash or failing
/// disk, so a deaf backup's timer is the one reason to change views.
pub fn deafening(elders: u32) -> Plan {
    let mut plan = of(3);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.crash, plan.faults.disk_error) = (0, 0, 0);
    (plan.faults.deaf, plan.faults.deaf_moments) = (2, 300);
    plan.plain = elders;
    plan
}

/// Five replicas, the last `elders` of them speaking none of the links'
/// capabilities, whose members crash at 2 moments in a thousand and stay
/// down up to 600 moments, twelve view timeouts, so a member of an older
/// build falls silent for long, while one member at a time goes deaf as
/// `deafening` has it (RULES.md D1682). Frames take up to 10 moments, and
/// none is lost. A replica counts a silent older member as nothing, so a
/// deaf one never reaches a quorum by it, and a group that lost its
/// primary still moves on.
pub fn silencing(elders: u32) -> Plan {
    let mut plan = of(5);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.disk_error) = (0, 0);
    (plan.faults.crash, plan.faults.down_moments) = (2, 600);
    (plan.faults.deaf, plan.faults.deaf_moments) = (2, 300);
    plan.plain = elders;
    plan
}

/// \[DESIGN\] `replicas` replicas whose links are cut both ways at random,
/// each pair by an even chance, at 3 moments in a thousand while none is
/// cut, for up to `moments` (RULES.md D4182, D4183). Short cuts flap the
/// links, and long ones stand while one member may reach a quorum the
/// primary does not. Frames take up to 10 moments, and none is lost.
/// Nothing else goes wrong.
pub fn parting(replicas: u32, moments: u64) -> Plan {
    let mut plan = of(replicas);
    plan.faults.weather = Weather { drop: 0, duplicate: 0, delay: 10, late: 0, late_delay: 1 };
    (plan.faults.partition, plan.faults.crash, plan.faults.disk_error) = (0, 0, 0);
    (plan.faults.parting, plan.faults.partition_moments) = ((3, 0), moments);
    plan
}

/// \[DESIGN\] `replicas` replicas one member of which, never the last
/// primary, is cut off alone both ways at 3 moments in a thousand while
/// none is, for up to `moments` (RULES.md D4182). Frames take up to 10
/// moments, and none is lost. Nothing else goes wrong, so the group has no
/// reason to change views.
pub fn isolating(replicas: u32, moments: u64) -> Plan {
    let mut plan = parting(replicas, moments);
    plan.faults.parting = (0, 3);
    plan
}
