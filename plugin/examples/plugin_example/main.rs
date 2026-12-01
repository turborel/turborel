//! An external plug-in of Turborel, whole, as `doc/client/07-plugins.md`
//! shows it. It is a program built on the plug-in SDK (`turborel_plugin`)
//! that serves an object of every kind a manifest declares, speaking
//! protocol 1 on its standard input and output. Its manifest,
//! `turborel-plugin.manifest`, is as the tests' `fixture.rs` writes it.
//!
//! SHOUT2 is SHOUT again, for the tests' second extension. The functions
//! PID, FAIL, CRASH, HANG, GARBAGE and HUGE show what the database does
//! of a program that fails. They give its process id, an ERROR of SQLSTATE
//! 22012, an exit, a call that never answers, a frame of no message, and
//! an answer longer than the database takes. A table of FILES (a log of
//! the changes applied) and an index of SORTED or NEAR are a file each in
//! the extension's directory, the program's working directory. The sink
//! EVENTS appends what it is told to `events.log` there. The host objects
//! serve a host plug-in's manifest, which declares them alone. They are in
//! `host_small.rs`, `host_store.rs` and `host_net.rs`, with LOOP and KEPT
//! in `replication.rs`, SHIPPED in `shipped.rs` and KEEP in `settings.rs`.
//! SETTING_OF and RUN (`settings.rs`) read and write settings. The
//! optimizer rules and the procedure that asks for statistics are in
//! `rules.rs`, and FILES and SORTED answer the planner's statistics. The
//! languages TOYZH, CRASHZH and TOYSTEM are in `languages.rs`.

mod files;
mod functions;
mod host_net;
mod host_small;
mod host_store;
mod indexes;
mod languages;
mod later;
mod replication;
mod rules;
mod services;
mod settings;
mod sha256;
mod shipped;

use turborel_plugin::{Plugin, serve};

/// The plug-in, every object by its name.
fn plugin() -> Plugin {
    let plugin = functions::with(Plugin::new("1.0.0"));
    let plugin = services::with(plugin);
    let plugin = languages::with(settings::with(later::with(plugin)));
    let plugin = shipped::with(replication::with(host_net::with(host_store::with(host_small::with(plugin)))));
    let plugin = plugin.rule("CONTRADICTION", rules::Contradiction).rule("BROKEN", rules::Broken { fails: false });
    let plugin = plugin.rule("ERRING", rules::Broken { fails: true }).procedure("SKEW", rules::Skew);
    let plugin = plugin.rule("NESTING", rules::Nesting { past: false }).rule("TOO_DEEP", rules::Nesting { past: true });
    plugin
        .engine("FILES", files::Files::default())
        .index_method("SORTED", indexes::Sorted)
        .index_method("NEAR", indexes::Sorted)
        .index_method("KEYED", indexes::Sorted)
}

fn main() {
    if serve(plugin()).is_err() {
        std::process::exit(1);
    }
}
