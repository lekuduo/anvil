use super::*;

#[test]
fn wav_audio_decodes_without_opening_an_output_device() {
    let bytes: Arc<[u8]> = vec![
        82, 73, 70, 70, 40, 0, 0, 0, 87, 65, 86, 69, 102, 109, 116, 32, 16, 0, 0, 0, 1, 0, 1, 0,
        64, 31, 0, 0, 128, 62, 0, 0, 2, 0, 16, 0, 100, 97, 116, 97, 4, 0, 0, 0, 0, 0, 255, 127,
    ]
    .into();
    let source = decoder(bytes).unwrap();
    assert_eq!(source.channels().get(), 1);
    assert_eq!(source.sample_rate().get(), 8000);
    assert_eq!(source.count(), 2);
}

#[test]
fn invalid_audio_returns_a_decoder_error() {
    assert!(decoder(Arc::from(b"not an audio file".as_slice())).is_err());
}
