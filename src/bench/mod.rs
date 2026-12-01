//! Benchmarking and calibration of the difficulty levels against a reference engine.
//!
//! Stockfish is used only as an external UCI opponent and judge: nothing of it is linked or copied
//! into this crate, and ordinary play never starts it.

pub mod calibrate;
pub mod openings;
pub mod progress;
pub mod report;
pub mod runner;
pub mod stats;
pub mod uci_client;

/// Chooses the reference opponent's `UCI_Elo` for a level.
///
/// The reference plays at the level's target Elo, clamped to the range the installed Stockfish
/// supports (`range`, read from its own `uci` output). The full-strength level is measured against
/// `max_reference_elo` instead. The returned note is non-empty whenever the reference Elo differs
/// from the target: such a measurement is relative to a different anchor and must be read that way.
pub fn reference_elo(target: u32, full_strength: bool, range: Option<(i64, i64)>, max_reference_elo: u32) -> (u32, String) {
    let wanted = if full_strength { max_reference_elo } else { target };
    let Some((min, max)) = range else {
        return (wanted, String::new());
    };
    let (min, max) = (min as u32, max as u32);
    if wanted < min {
        (
            min,
            format!(
                "target {target} is below Stockfish's lowest UCI_Elo ({min}): measured against that floor, so the estimate is an extrapolation below the reference scale"
            ),
        )
    } else if wanted > max {
        (max, format!("reference capped at Stockfish's highest UCI_Elo ({max})"))
    } else if full_strength {
        (wanted, format!("full-strength engine measured against UCI_Elo {wanted}; its strength may exceed this"))
    } else {
        (wanted, String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::reference_elo;

    #[test]
    fn reference_follows_the_target_inside_the_supported_range() {
        assert_eq!(reference_elo(1800, false, Some((1320, 3190)), 3000), (1800, String::new()));
        assert_eq!(reference_elo(1320, false, Some((1320, 3190)), 3000).0, 1320);
    }

    #[test]
    fn levels_below_the_floor_are_anchored_to_it_and_say_so() {
        let (elo, note) = reference_elo(500, false, Some((1320, 3190)), 3000);
        assert_eq!(elo, 1320);
        assert!(note.contains("below Stockfish's lowest UCI_Elo (1320)"), "{note}");
    }

    #[test]
    fn maximum_uses_the_configured_reference_and_is_capped_by_the_engine() {
        assert_eq!(reference_elo(2500, true, Some((1320, 3190)), 3000).0, 3000);
        let (elo, note) = reference_elo(2500, true, Some((1320, 2850)), 3000);
        assert_eq!(elo, 2850);
        assert!(note.contains("capped"), "{note}");
    }

    #[test]
    fn without_a_known_range_the_target_is_used_unchanged() {
        assert_eq!(reference_elo(700, false, None, 3000), (700, String::new()));
    }
}
