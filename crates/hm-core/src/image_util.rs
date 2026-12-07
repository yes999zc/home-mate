//! Zero-dependency strict image header & dimension validators.
//!
//! Used by both `api/devices.rs` (`display_image`: PNG / Baseline JPEG SOF0)
//! and `gateway/camera.rs` (`camera_frame`: Baseline JPEG SOF0).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageLimits {
    pub min_bytes: usize,
    pub max_bytes: usize,
    pub max_width: u32,
    pub max_height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ValidatedImage {
    pub format: &'static str,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageValidationError {
    TooLarge(String),
    Invalid(String),
}

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn check_size(bytes: &[u8], limits: ImageLimits) -> Result<(), ImageValidationError> {
    if bytes.len() > limits.max_bytes {
        return Err(ImageValidationError::TooLarge(format!(
            "image payload {} bytes exceeds {} byte limit",
            bytes.len(),
            limits.max_bytes
        )));
    }
    if bytes.len() < limits.min_bytes {
        return Err(ImageValidationError::Invalid(format!(
            "image payload {} bytes is smaller than minimum {} bytes",
            bytes.len(),
            limits.min_bytes
        )));
    }
    Ok(())
}

fn validate_jpeg_markers(
    bytes: &[u8],
    limits: ImageLimits,
) -> Result<ValidatedImage, ImageValidationError> {
    if bytes.len() < 2 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return Err(ImageValidationError::Invalid(
            "unsupported image format; expected baseline JPEG (SOF0)".into(),
        ));
    }

    let mut i = 2usize;
    let mut sof0: Option<(u32, u32)> = None;
    let mut saw_sos = false;

    while i < bytes.len() {
        if bytes[i] != 0xFF {
            return Err(ImageValidationError::Invalid(
                "malformed JPEG marker stream".into(),
            ));
        }
        while i < bytes.len() && bytes[i] == 0xFF {
            i += 1;
        }
        if i >= bytes.len() {
            return Err(ImageValidationError::Invalid(
                "truncated JPEG marker stream".into(),
            ));
        }
        let marker = bytes[i];
        i += 1;
        if marker == 0x00 {
            return Err(ImageValidationError::Invalid(
                "unexpected stuffed byte 0xFF 0x00 before SOS".into(),
            ));
        }
        if marker == 0xD8 {
            return Err(ImageValidationError::Invalid(
                "duplicate JPEG SOI marker".into(),
            ));
        }
        // Standalone markers without a length field (TEM + RST0..RST7).
        if marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            continue;
        }
        if marker == 0xD9 {
            let Some((width, height)) = sof0 else {
                return Err(ImageValidationError::Invalid(
                    "JPEG missing baseline SOF0 header".into(),
                ));
            };
            if !saw_sos {
                return Err(ImageValidationError::Invalid(
                    "JPEG missing SOS scan data before EOI".into(),
                ));
            }
            return Ok(ValidatedImage {
                format: "jpeg",
                width,
                height,
            });
        }
        if i + 2 > bytes.len() {
            return Err(ImageValidationError::Invalid(
                "truncated JPEG marker length".into(),
            ));
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return Err(ImageValidationError::Invalid(
                "invalid or truncated JPEG segment".into(),
            ));
        }
        if marker == 0xC2 {
            return Err(ImageValidationError::Invalid(
                "progressive JPEG (SOF2) is not supported; use baseline JPEG (SOF0) or PNG".into(),
            ));
        }
        if matches!(
            marker,
            0xC1 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
        ) {
            return Err(ImageValidationError::Invalid(format!(
                "unsupported JPEG SOF marker 0x{marker:02X}; only baseline JPEG (SOF0) is supported"
            )));
        }
        if marker == 0xC0 {
            if sof0.is_some() {
                return Err(ImageValidationError::Invalid(
                    "duplicate JPEG SOF0 header".into(),
                ));
            }
            if seg_len < 7 {
                return Err(ImageValidationError::Invalid(
                    "truncated JPEG SOF0 header".into(),
                ));
            }
            let height = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
            let width = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            if width == 0 || height == 0 || width > limits.max_width || height > limits.max_height {
                return Err(ImageValidationError::Invalid(format!(
                    "JPEG dimensions {width}x{height} out of allowed 1..={} x 1..={} bounds",
                    limits.max_width, limits.max_height
                )));
            }
            sof0 = Some((width, height));
            i += seg_len;
            continue;
        }
        if marker == 0xDA {
            if sof0.is_none() {
                return Err(ImageValidationError::Invalid(
                    "JPEG missing baseline SOF0 header before SOS".into(),
                ));
            }
            saw_sos = true;
            i += seg_len;
            while i < bytes.len() {
                if bytes[i] != 0xFF {
                    i += 1;
                    continue;
                }
                let marker_start = i;
                if i + 1 < bytes.len() && bytes[i + 1] == 0x00 {
                    i += 2;
                    continue;
                }
                while i < bytes.len() && bytes[i] == 0xFF {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(ImageValidationError::Invalid(
                        "truncated JPEG scan data before EOI".into(),
                    ));
                }
                let scan_marker = bytes[i];
                if scan_marker == 0x00 {
                    return Err(ImageValidationError::Invalid(
                        "invalid stuffed sequence 0xFF 0xFF 0x00 in JPEG scan data".into(),
                    ));
                }
                if (0xD0..=0xD7).contains(&scan_marker) {
                    i += 1;
                    continue;
                }
                i = marker_start;
                break;
            }
            continue;
        }
        i += seg_len;
    }

    if sof0.is_none() {
        Err(ImageValidationError::Invalid(
            "JPEG missing baseline SOF0 header".into(),
        ))
    } else if !saw_sos {
        Err(ImageValidationError::Invalid(
            "JPEG missing SOS scan data".into(),
        ))
    } else {
        Err(ImageValidationError::Invalid(
            "JPEG missing EOI marker".into(),
        ))
    }
}

/// Zero-dependency strict validator for PNG and Baseline JPEG (`SOF0`) images.
pub fn validate_png_or_baseline_jpeg(
    bytes: &[u8],
    limits: ImageLimits,
) -> Result<ValidatedImage, ImageValidationError> {
    check_size(bytes, limits)?;

    // PNG: 8-byte signature + 4-byte IHDR length (13) + "IHDR" + 4-byte W + 4-byte H
    if bytes.starts_with(&PNG_SIG) {
        if bytes.len() < 24 {
            return Err(ImageValidationError::Invalid(
                "invalid PNG header (truncated)".into(),
            ));
        }
        let ihdr_len = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        if ihdr_len != 13 || &bytes[12..16] != b"IHDR" {
            return Err(ImageValidationError::Invalid(
                "invalid PNG header (missing IHDR chunk)".into(),
            ));
        }
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        if width == 0 || height == 0 || width > limits.max_width || height > limits.max_height {
            return Err(ImageValidationError::Invalid(format!(
                "PNG dimensions {width}x{height} out of allowed 1..={} x 1..={} bounds",
                limits.max_width, limits.max_height
            )));
        }
        return Ok(ValidatedImage {
            format: "png",
            width,
            height,
        });
    }

    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        return validate_jpeg_markers(bytes, limits);
    }

    Err(ImageValidationError::Invalid(
        "unsupported image format; expected PNG or baseline JPEG (SOF0)".into(),
    ))
}

/// Zero-dependency strict validator for Baseline JPEG (`SOI` + `SOF0`) images.
pub fn validate_baseline_jpeg(
    bytes: &[u8],
    limits: ImageLimits,
) -> Result<ValidatedImage, ImageValidationError> {
    check_size(bytes, limits)?;
    validate_jpeg_markers(bytes, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jpeg(sof_marker: u8, width: u16, height: u16, extra: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + extra);
        out.extend_from_slice(&[0xFF, 0xD8]);
        out.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x0A, b'J', b'F', b'I', b'F', 0, 1, 1, 0]);
        out.extend_from_slice(&[0xFF, sof_marker, 0x00, 0x0B, 8]);
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&[1, 1, 0x11, 0]);
        out.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0]);
        out.resize(out.len() + extra, 0x55);
        out.extend_from_slice(&[0xFF, 0xD9]);
        out
    }

    fn make_png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(33);
        out.extend_from_slice(&PNG_SIG);
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        out
    }

    #[test]
    fn baseline_jpeg_validator_accepts_sof0_and_rejects_png_sof2_and_bounds() {
        let limits = ImageLimits {
            min_bytes: 24,
            max_bytes: 96 * 1024,
            max_width: 2048,
            max_height: 2048,
        };
        let valid = make_jpeg(0xC0, 640, 480, 16);
        assert_eq!(
            validate_baseline_jpeg(&valid, limits).unwrap(),
            ValidatedImage {
                format: "jpeg",
                width: 640,
                height: 480,
            }
        );

        let png = make_png(320, 240);
        assert!(matches!(
            validate_baseline_jpeg(&png, limits),
            Err(ImageValidationError::Invalid(_))
        ));
        assert_eq!(
            validate_png_or_baseline_jpeg(&png, limits).unwrap(),
            ValidatedImage {
                format: "png",
                width: 320,
                height: 240,
            }
        );

        let sof2 = make_jpeg(0xC2, 640, 480, 16);
        let err = validate_baseline_jpeg(&sof2, limits).unwrap_err();
        assert!(matches!(err, ImageValidationError::Invalid(ref m) if m.contains("SOF2")));

        let zero = make_jpeg(0xC0, 0, 480, 16);
        assert!(matches!(
            validate_baseline_jpeg(&zero, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        let too_wide = make_jpeg(0xC0, 2049, 480, 16);
        assert!(matches!(
            validate_baseline_jpeg(&too_wide, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        let too_big = make_jpeg(0xC0, 640, 480, 96 * 1024);
        assert!(matches!(
            validate_baseline_jpeg(&too_big, limits),
            Err(ImageValidationError::TooLarge(_))
        ));
    }

    #[test]
    fn baseline_jpeg_validator_enforces_sos_eoi_stuffing_and_rejects_post_sof0_sof2() {
        let limits = ImageLimits {
            min_bytes: 24,
            max_bytes: 96 * 1024,
            max_width: 2048,
            max_height: 2048,
        };

        // Helper building SOI + APP0 + SOF0(640x480) prefix without SOS/EOI.
        let sof0_prefix = || {
            vec![
                0xFF, 0xD8, // SOI
                0xFF, 0xE0, 0x00, 0x0A, b'J', b'F', b'I', b'F', 0, 1, 1, 0, // APP0
                0xFF, 0xC0, 0x00, 0x0B, 8, 0x01, 0xE0, 0x02, 0x80, 1, 1, 0x11,
                0, // SOF0 640x480
            ]
        };

        // 1. [SOF0][SOF2][SOS][EOI] rejected
        let mut sof0_then_sof2 = sof0_prefix();
        sof0_then_sof2.extend_from_slice(&[
            0xFF, 0xC2, 0x00, 0x0B, 8, 0x01, 0xE0, 0x02, 0x80, 1, 1, 0x11, 0,
        ]);
        sof0_then_sof2.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0xFF, 0xD9]);
        let err = validate_baseline_jpeg(&sof0_then_sof2, limits).unwrap_err();
        assert!(matches!(err, ImageValidationError::Invalid(ref m) if m.contains("SOF2")));

        // 2. [SOF0][no SOS/EOI] rejected
        let no_sos_eoi = sof0_prefix();
        assert!(matches!(
            validate_baseline_jpeg(&no_sos_eoi, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        // 3. [SOF0][EOI without SOS] rejected
        let mut eoi_no_sos = sof0_prefix();
        eoi_no_sos.extend_from_slice(&[0xFF, 0xD9]);
        assert!(matches!(
            validate_baseline_jpeg(&eoi_no_sos, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        // 4. [SOF0][SOS][no EOI] rejected
        let mut sos_no_eoi = sof0_prefix();
        sos_no_eoi.extend_from_slice(&[0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0x55, 0x55]);
        assert!(matches!(
            validate_baseline_jpeg(&sos_no_eoi, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        // 5. [SOF0][duplicate SOF0][SOS][EOI] and [SOF0][duplicate SOI][SOS][EOI] rejected
        let mut dup_sof0 = sof0_prefix();
        dup_sof0.extend_from_slice(&[
            0xFF, 0xC0, 0x00, 0x0B, 8, 0x01, 0xE0, 0x02, 0x80, 1, 1, 0x11, 0, 0xFF, 0xDA, 0x00,
            0x08, 1, 1, 0, 0, 63, 0, 0xFF, 0xD9,
        ]);
        assert!(matches!(
            validate_baseline_jpeg(&dup_sof0, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        let mut dup_soi = sof0_prefix();
        dup_soi.extend_from_slice(&[
            0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0xFF, 0xD9,
        ]);
        assert!(matches!(
            validate_baseline_jpeg(&dup_soi, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        // 6. Invalid 0xFF 0xFF 0x00 inside scan data rejected
        let mut bad_scan_stuffing = sof0_prefix();
        bad_scan_stuffing.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0x11, 0xFF, 0xFF, 0x00, 0x22, 0xFF, 0xD9,
        ]);
        assert!(matches!(
            validate_baseline_jpeg(&bad_scan_stuffing, limits),
            Err(ImageValidationError::Invalid(_))
        ));

        // 7. Valid stuffed scan bytes (0xFF 0x00) + RST0 (0xFF 0xD0) + EOI accepted
        let mut valid_stuffed_rst = sof0_prefix();
        valid_stuffed_rst.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x08, 1, 1, 0, 0, 63, 0, 0xFF, 0x00, 0x55, 0xFF, 0xD0, 0x11, 0xFF,
            0xD9,
        ]);
        assert_eq!(
            validate_baseline_jpeg(&valid_stuffed_rst, limits).unwrap(),
            ValidatedImage {
                format: "jpeg",
                width: 640,
                height: 480,
            }
        );
    }
}
