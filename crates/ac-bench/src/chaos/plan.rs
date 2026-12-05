//! `FaultPlan` (plan §11.1 "Determinism", §4.1 rule 10): every fault decision of a trial
//! comes from `ChaCha8Rng::seed_from_u64(trial_seed(seed, case, attempt))`, so the
//! faults of a trial never depend on scheduling, concurrency or the order trials run in.

use rand::{Rng, RngCore, SeedableRng};
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::suite::{FuzzStrategy, Profile};

/// `u64::from_le_bytes(sha256("{seed}:{case_id}:{attempt}")[0..8])`. Never `std::hash`,
/// which isn't stable across Rust versions.
pub fn trial_seed(seed: u64, case_id: &str, attempt: u32) -> u64 {
    let digest = Sha256::digest(format!("{seed}:{case_id}:{attempt}").as_bytes());
    let mut bytes = [0_u8; 8];
    for (to, from) in bytes.iter_mut().zip(digest.iter()) {
        *to = *from;
    }
    u64::from_le_bytes(bytes)
}

/// How a `malformed_frame` line is broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MalformedKind {
    /// A JSON object cut short.
    Truncated,
    /// Bytes that aren't UTF-8.
    InvalidUtf8,
    /// `"jsonrpc": "1.0"`.
    WrongVersion,
}

impl MalformedKind {
    /// The name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Truncated => "truncated",
            Self::InvalidUtf8 => "invalid_utf8",
            Self::WrongVersion => "wrong_version",
        }
    }
}

/// The faults of one trial.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialFaults {
    /// The trial seed (also seeds the argument fuzzer).
    pub seed: u64,
    /// Fuzz the arguments with one of these strategies.
    pub fuzz: Option<Vec<FuzzStrategy>>,
    /// Send a malformed line before the call.
    pub malformed: Option<MalformedKind>,
    /// Cancel the call after this many milliseconds.
    pub cancel_after_ms: Option<u64>,
    /// Send this many concurrent copies of the call.
    pub burst: Option<u32>,
    /// Stop reading the server's output for this many milliseconds.
    pub slow_reader_ms: Option<u64>,
    /// Kill the server mid-call and respawn it (modern era).
    pub restart: bool,
    /// Send the call twice.
    pub duplicate_request: bool,
}

impl TrialFaults {
    /// No fault at all (argument fuzzing included).
    pub fn is_clean(&self) -> bool {
        self.fuzz.is_none()
            && self.malformed.is_none()
            && self.cancel_after_ms.is_none()
            && self.burst.is_none()
            && self.slow_reader_ms.is_none()
            && !self.restart
            && !self.duplicate_request
    }

    /// `name` or `name:detail` per fault (fuzzing is reported by the fuzzer).
    pub fn labels(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Some(kind) = self.malformed {
            out.push(format!("malformed_frame:{}", kind.as_str()));
        }
        if let Some(ms) = self.cancel_after_ms {
            out.push(format!("cancel_midflight:{ms}ms"));
        }
        if let Some(size) = self.burst {
            out.push(format!("burst:{size}"));
        }
        if let Some(ms) = self.slow_reader_ms {
            out.push(format!("slow_reader:{ms}ms"));
        }
        if self.restart {
            out.push("restart".to_owned());
        }
        if self.duplicate_request {
            out.push("duplicate_request".to_owned());
        }
        out
    }

    /// An RNG for the trial's argument fuzzing.
    pub fn fuzz_rng(&self) -> ChaCha8Rng {
        ChaCha8Rng::seed_from_u64(self.seed ^ 0xF0_22_F0_22_F0_22_F0_22)
    }
}

/// Decides faults per trial.
#[derive(Clone, Copy, Debug)]
pub struct FaultPlan {
    seed: u64,
}

fn hit(rng: &mut ChaCha8Rng, p: f64) -> bool {
    rng.random::<f64>() < p
}

fn between(rng: &mut ChaCha8Rng, range: [u64; 2]) -> u64 {
    let [lo, hi] = range;
    if hi <= lo {
        lo
    } else {
        rng.random_range(lo..=hi)
    }
}

impl FaultPlan {
    /// A plan for the master `seed`.
    pub fn new(seed: u64) -> Self {
        Self { seed }
    }

    /// The faults of `case_id`'s attempt `attempt` under `profiles` (in the order the
    /// case names them; a later profile can add faults, never remove them). Every
    /// configured fault draws from the RNG whether or not it fires, so the draws of one
    /// fault never shift another's.
    pub fn for_trial(&self, profiles: &[&Profile], case_id: &str, attempt: u32) -> TrialFaults {
        let seed = trial_seed(self.seed, case_id, attempt);
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        let mut faults = TrialFaults {
            seed,
            ..TrialFaults::default()
        };
        for profile in profiles {
            if let Some(fuzz) = &profile.arg_fuzz
                && hit(&mut rng, fuzz.p)
            {
                let strategies = if fuzz.strategies.is_empty() {
                    FuzzStrategy::ALL.to_vec()
                } else {
                    fuzz.strategies.clone()
                };
                faults.fuzz = Some(strategies);
            }
            if let Some(chance) = &profile.malformed_frame {
                let fire = hit(&mut rng, chance.p);
                let kind = match rng.random_range(0..3_u8) {
                    0 => MalformedKind::Truncated,
                    1 => MalformedKind::InvalidUtf8,
                    _ => MalformedKind::WrongVersion,
                };
                if fire {
                    faults.malformed = Some(kind);
                }
            }
            if let Some(cancel) = &profile.cancel_midflight {
                let fire = hit(&mut rng, cancel.p);
                let after = between(&mut rng, cancel.after_ms);
                if fire {
                    faults.cancel_after_ms = Some(after);
                }
            }
            if let Some(burst) = &profile.burst
                && hit(&mut rng, burst.p)
            {
                faults.burst = Some(burst.size.max(1));
            }
            if let Some(slow) = &profile.slow_reader
                && hit(&mut rng, slow.p)
            {
                faults.slow_reader_ms = Some(slow.ms);
            }
            if let Some(restart) = &profile.restart
                && hit(&mut rng, restart.p)
            {
                faults.restart = true;
            }
            if let Some(dup) = &profile.duplicate_request
                && hit(&mut rng, dup.p)
            {
                faults.duplicate_request = true;
            }
        }
        // Consume one more value so future additions don't change the fuzz seed.
        let _ = rng.next_u64();
        faults
    }
}
