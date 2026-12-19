//! Compile-time guarantees of the safety guard.

/// FAILURE-MODES G1: a debug build has no way to write a real disk. The
/// only function that authorises one, `Guard::authorize_confirmed`, must not
/// exist, so code calling it must not compile.
#[test]
#[cfg(debug_assertions)]
fn debug_build_has_no_physical_path() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/authorize_confirmed_missing.rs");
}

/// FAILURE-MODES P0-9: code outside the guard can't make the `WriteProof`
/// that `BlockWrite` needs, so it can't write a sector.
#[test]
fn write_proof_cannot_be_forged() {
    let t = trybuild::TestCases::new();
    t.compile_fail("tests/ui/write_proof_cannot_be_forged.rs");
}
