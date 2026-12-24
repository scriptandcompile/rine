//! msvcrt random numbers: the `rand` and `srand` pair (issue #55).
//! The run's `[determinism]` seed, read from the published config file the
//! way the virtual clock reads its epoch (issue #52), starts the run's
//! seeded random stream; the guest's own `srand` reseeds it.

use std::sync::Mutex;

/// The linear congruential step MSVC's `rand` advances by: multiply the
/// state by 214013, add 2531011, and read the answer from bits 16 to 30
/// of the new state - values 0 through 32767, `RAND_MAX`'s own range.
const LCG_MULT: u32 = 214013;
const LCG_ADD: u32 = 2531011;

/// The run's seeded random stream as an LCG state that `rand` advances
/// one step and `srand` restarts from the seed the guest names.
struct RandStream {
    state: u32,
}

impl RandStream {
    /// The stream one seed answers twice: the state starts at the seed and
    /// every `rand` step follows the one linear congruential walk.
    fn seeded(seed: u32) -> Self {
        Self { state: seed }
    }

    /// `srand`: restart the stream from the guest's seed.
    fn reseed(&mut self, seed: u32) {
        self.state = seed;
    }

    /// `rand`: advance the state one MSVC step and answer bits 16 to 30
    /// of the new state - the 0 through 32767 `RAND_MAX` bounds.
    fn next(&mut self) -> i32 {
        self.state = self.state.wrapping_mul(LCG_MULT).wrapping_add(LCG_ADD);
        ((self.state >> 16) & 0x7fff) as i32
    }
}

/// The `[determinism]` seed is 64 bits wide and the stream state 32, so
/// the fold keeps the seed's high half visible: a seed differing only in
/// the high half still answers differently.
fn fold_seed(seed: u64) -> u32 {
    (seed ^ (seed >> 32)) as u32
}

/// The stream's start state: the config seed when the run spelled one,
/// the host wall clock's sub-second remainder when it did not. With no
/// seed the stream stays as unreproducible as the runtime was before the
/// knob found a consumer, and a run that fixed the clock epoch alone
/// still answers random values from wherever the clock landed.
fn initial_state() -> u32 {
    match rine_types::filesystem::published_determinism_config().seed {
        Some(seed) => fold_seed(seed),
        None => std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default(),
    }
}

/// The run's seeded random stream: one stream every `rand` and `srand`
/// call in the run shares, locked because guest threads overlap freely
/// on the CRT.
// Owner: the CRT random module, the `rand`/`srand` pair. It addresses no
// handle space: the run's seeded stream. The run's session state bundle
// owns the stream (issue #92, roadmap R10e): a second attempt in one
// process reseeds the run's stream from its own config seed.
fn shared_stream() -> &'static Mutex<RandStream> {
    rine_types::session_state::state_cell(|| Mutex::new(RandStream::seeded(initial_state())))
}

/// `rand`: the next value of the run's seeded random stream. A panicked
/// holder left the stream mid-step, never torn, so its answer carries on.
///
/// # Safety
/// Steps the locked seeded random stream and takes no pointer arguments.
pub unsafe fn rand() -> core::ffi::c_int {
    let mut stream = shared_stream()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    stream.next()
}

/// `srand`: restart the run's seeded random stream from the guest's seed.
///
/// # Safety
/// Restarts the locked seeded random stream and takes no pointer arguments.
pub unsafe fn srand(seed: core::ffi::c_uint) {
    let mut stream = shared_stream()
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    stream.reseed(seed);
}

#[cfg(test)]
mod tests {
    use super::RandStream;

    #[test]
    fn one_seed_answers_the_same_sequence_to_both_streams() {
        let mut first = RandStream::seeded(7);
        let mut second = RandStream::seeded(7);
        for _ in 0..5 {
            assert_eq!(
                first.next(),
                second.next(),
                "one seed answers the same stream to two runs"
            );
        }
    }

    #[test]
    fn another_seed_answers_a_different_first_value() {
        let mut seven = RandStream::seeded(7);
        let mut nine = RandStream::seeded(9);
        assert_ne!(
            seven.next(),
            nine.next(),
            "the seed the config spells drives the value the runtime hands out"
        );
    }

    #[test]
    fn the_seed_one_stream_answers_the_known_msvcrt_sequence() {
        // Known-good MSVC CRT vector, from the spec for the classic
        // linear congruential step: srand(1), then rand answers 41 and
        // 18467 - an independent source, not a re-run of the code here.
        let mut stream = RandStream::seeded(1);
        assert_eq!(stream.next(), 41);
        assert_eq!(stream.next(), 18467);
    }
}
