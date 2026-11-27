use super::*;

fn media(kind: MediaKind, mime: &str) -> Media {
    Media {
        kind,
        mime: mime.into(),
        direct_path: "/v/x".into(),
        media_key: vec![],
        file_enc_sha256: vec![],
        file_sha256: vec![],
        file_length: 1000,
        seconds: 0,
        animated: false,
    }
}

#[test]
fn what_each_media_becomes() {
    assert_eq!(
        plan(&media(MediaKind::Image, "image/jpeg")),
        Ok(Plan::Still)
    );
    assert_eq!(
        plan(&media(MediaKind::Video, "video/mp4")),
        Ok(Plan::Animated)
    );
    assert_eq!(
        plan(&media(MediaKind::Document, "image/png")),
        Ok(Plan::Still)
    );
    assert_eq!(
        plan(&media(MediaKind::Document, "image/gif")),
        Ok(Plan::Animated)
    );
    let mut animated = media(MediaKind::Sticker, "image/webp");
    animated.animated = true;
    assert_eq!(plan(&animated), Ok(Plan::Keep { animated: true }));
    let audio = plan(&media(MediaKind::Audio, "audio/ogg")).unwrap_err();
    assert!(audio.contains("cannot become a sticker"), "{audio}");
    let pdf = plan(&media(MediaKind::Document, "application/pdf")).unwrap_err();
    assert!(pdf.contains("application/pdf"), "{pdf}");
    let mut huge = media(MediaKind::Video, "video/mp4");
    huge.file_length = MAX_INPUT + 1;
    assert!(plan(&huge).unwrap_err().contains("too large"));
}

/// A test input made by ffmpeg itself.
fn sample(name: &str, args: &[&str]) -> Vec<u8> {
    let dir = WorkDir::new().unwrap();
    let path = dir.path.join(name);
    let status = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y"])
        .args(args)
        .arg(&path)
        .status()
        .expect("ffmpeg is needed for these tests");
    assert!(status.success());
    std::fs::read(&path).unwrap()
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

#[tokio::test]
async fn a_photo_becomes_a_small_still_sticker() {
    let photo = sample(
        "photo.jpg",
        &[
            "-f",
            "lavfi",
            "-i",
            "mandelbrot=s=1600x1200",
            "-frames:v",
            "1",
        ],
    );
    let sticker = make(photo, Plan::Still).await.unwrap();
    assert!(is_webp(&sticker.webp));
    assert!(!sticker.animated);
    assert!(
        sticker.webp.len() > 1000 && sticker.webp.len() <= STILL_LIMIT,
        "{}",
        sticker.webp.len()
    );
    assert!(!sticker.webp.windows(4).any(|w| w == b"ANIM"));
}

#[tokio::test]
async fn a_video_becomes_an_animated_sticker() {
    let video = sample(
        "video.mp4",
        &[
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=1280x720:d=8",
            "-pix_fmt",
            "yuv420p",
        ],
    );
    let sticker = make(video, Plan::Animated).await.unwrap();
    assert!(is_webp(&sticker.webp));
    assert!(sticker.animated);
    assert!(
        sticker.webp.len() <= ANIMATED_LIMIT,
        "{}",
        sticker.webp.len()
    );
    assert!(sticker.webp.windows(4).any(|w| w == b"ANIM"));
}

#[tokio::test]
async fn bytes_that_are_no_image_fail_with_ffmpeg_s_reason() {
    let error = make(b"not an image".to_vec(), Plan::Still)
        .await
        .unwrap_err();
    assert!(
        error.starts_with("ffmpeg could not convert the media"),
        "{error}"
    );
}

#[tokio::test]
async fn a_sticker_is_kept_as_it_is() {
    let kept = make(b"RIFFxxxxWEBP".to_vec(), Plan::Keep { animated: true })
        .await
        .unwrap();
    assert_eq!(
        (kept.webp.as_slice(), kept.animated),
        (&b"RIFFxxxxWEBP"[..], true)
    );
}
