//! Helpers for tests that need a tool or service the machine may lack.

/// Set to `1` to make a missing test tool fail the test instead of skipping
/// it; CI sets it so a runner change cannot silently stop tests from running.
pub const REQUIRE_TEST_TOOLS: &str = "KESTREL_REQUIRE_TEST_TOOLS";

/// Reports that a test cannot run here because of `reason`, such as a
/// missing Xvfb or PulseAudio server; the caller then returns early. Panics
/// instead when [`REQUIRE_TEST_TOOLS`] is `1`.
pub fn skip(reason: &str) {
    if std::env::var_os(REQUIRE_TEST_TOOLS).is_some_and(|value| value == "1") {
        panic!("{REQUIRE_TEST_TOOLS}=1 but this test cannot run: {reason}");
    }
    eprintln!("skipping: {reason}");
}
