#[path = "../src/media.rs"]
mod media;

use base64::{engine::general_purpose::STANDARD, Engine};
use media::{intervals, note_indices, soundtrack, RATE};

#[test]
fn exact_boundaries_and_leading_notes_follow_the_existing_script() {
    let starts = [0.3, 2.0, 5.0];
    let notes = [5.0, 0.0, 2.0, 1.99, 7.0, 7.01];
    assert_eq!(
        note_indices(&starts, 7.0, &notes),
        [vec![1, 3], vec![2], vec![0, 4]]
    );
    assert_eq!(
        note_indices(&[0.0, 2.0, 2.0], 6.0, &[2.0]),
        [vec![], vec![], vec![0]]
    );
}

#[test]
fn frame_count_reconciles_only_inside_the_quarter_second_tolerance() {
    let marks = intervals(&[0.4, 1.0], 3.0, Some(3 * RATE + 10)).unwrap();
    assert_eq!(marks, [0, RATE, 3 * RATE + 10]);
    assert!(intervals(&[0.0], 1.0, Some(RATE + RATE / 4 + 1)).is_err());
    assert!(intervals(&[0.0, 0.0], 1.0, None).is_err());
    assert!(intervals(&[0.0], 180.01, None).is_err());
    assert!(intervals(&[0.0, 1.0], 1.01, Some(RATE)).is_err());
    assert!(intervals(&[0.0, 150.0, 300.0, 450.0], 600.0, None).is_err());
}

#[test]
fn byte_exact_pcm_slice_and_riff_lengths() {
    let data = soundtrack(&[99, 99, 0, 0, 255, 127, 11, 12], 1, 3).unwrap();
    let wav = STANDARD
        .decode(data.strip_prefix("data:audio/wav;base64,").unwrap())
        .unwrap();
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[4..8], &40u32.to_le_bytes());
    assert_eq!(&wav[8..16], b"WAVEfmt ");
    assert_eq!(&wav[20..24], &[1, 0, 1, 0]);
    assert_eq!(&wav[24..28], &(RATE as u32).to_le_bytes());
    assert_eq!(&wav[34..40], b"\x10\0data");
    assert_eq!(&wav[40..44], &4u32.to_le_bytes());
    assert_eq!(&wav[44..], &[0, 0, 255, 127]);
    assert!(soundtrack(&[0; 4], 0, 3).is_err());
}
