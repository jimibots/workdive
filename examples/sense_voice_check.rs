//! Verify the in-process SenseVoice path: load the checkpoint, transcribe a wav.
//!
//!     cargo run --release --example sense_voice_check -- <wav>
//!
//! Uses the same model directory as the app (`~/.config/workdive/models/sense-voice`),
//! so a pass here means the route will work at runtime.

fn main() {
    let wav = std::env::args().nth(1).unwrap_or_else(|| {
        eprintln!("usage: sense_voice_check <16k mono wav>");
        std::process::exit(2);
    });
    let path = std::path::Path::new(&wav);
    let samples = workdive::models::speech::local::read_wav(path).unwrap_or_else(|e| {
        eprintln!("cannot read {wav}: {e}");
        std::process::exit(1);
    });
    println!(
        "audio: {:.2}s ({} samples)",
        samples.len() as f32 / 16_000.0,
        samples.len()
    );
    let started = std::time::Instant::now();
    match workdive::models::speech::local::transcribe(&samples) {
        Ok(text) => {
            println!("transcribed in {:.2}s", started.elapsed().as_secs_f64());
            println!("text: {text}");
        }
        Err(e) => {
            eprintln!("failed: {e}");
            std::process::exit(1);
        }
    }
}
