//! First-run download of the speech models (about 500 MB) from Hugging Face and GitHub.
//! Resumable: a half-finished file is kept as `<name>.part` and continued with a Range request.
use anyhow::{anyhow, Result};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct Item {
    pub rel: &'static str,
    pub url: &'static str,
    pub size: u64,
}

/// What the default voice (Kokoro v1.0) and the default ears (Parakeet 110M, int8) need.
const ITEMS: &[Item] = &[
    Item { rel: "silero_vad.onnx", url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/silero_vad.onnx", size: 643_854 },
    // an archive: `rel` is a file inside it, `size` the archive's
    Item { rel: "sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8/encoder.int8.onnx", url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-nemo-parakeet_tdt_transducer_110m-en-36000-int8.tar.bz2", size: 108_035_095 },
    Item { rel: "wespeaker_en_voxceleb_resnet34.onnx", url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_resnet34.onnx", size: 26_534_404 },
    Item { rel: "kokoro-multi-lang-v1_0/model.onnx", url: "https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_0/resolve/main/model.onnx", size: 325_560_556 },
    Item { rel: "kokoro-multi-lang-v1_0/voices.bin", url: "https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_0/resolve/main/voices.bin", size: 28_200_960 },
    Item { rel: "kokoro-multi-lang-v1_0/tokens.txt", url: "https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_0/resolve/main/tokens.txt", size: 687 },
    Item { rel: "kokoro-multi-lang-v1_0/lexicon-us-en.txt", url: "https://huggingface.co/csukuangfj/kokoro-multi-lang-v1_0/resolve/main/lexicon-us-en.txt", size: 5_956_885 },
];

/// Unpacks the archive's one folder, moving it into place only once it is whole. In-process: not every system `tar` reads bzip2.
fn unpack(dir: &Path, archive: &Path, dest: &Path) -> Result<()> {
    let folder = dest.parent().unwrap();
    let tmp = dir.join("unpack.tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    let file = std::fs::File::open(archive)?;
    if let Err(e) = tar::Archive::new(bzip2::read::BzDecoder::new(file)).unpack(&tmp) {
        let _ = std::fs::remove_file(archive); // damaged: fetch it again next time
        return Err(anyhow!("could not unpack {}: {e}", archive.display()));
    }
    std::fs::remove_file(archive)?; // it sits inside `folder`, so before that is replaced
    let _ = std::fs::remove_dir_all(folder);
    std::fs::rename(tmp.join(folder.file_name().unwrap()), folder)?;
    std::fs::remove_dir_all(&tmp)?;
    Ok(())
}

pub fn missing(dir: &Path) -> Vec<&'static Item> {
    ITEMS.iter().filter(|i| std::fs::metadata(dir.join(i.rel)).map_or(true, |m| m.len() == 0)).collect()
}

/// Downloads whatever is missing; `progress(done_bytes, total_bytes)` is called a few times a second.
pub fn download(dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<()> {
    let todo = missing(dir);
    let total: u64 = todo.iter().map(|i| i.size).sum();
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60)) // a stalled connection errors out instead of hanging
        .build();
    let mut done = 0u64;
    for it in todo {
        let dest = dir.join(it.rel);
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let part = PathBuf::from(format!("{}.part", dest.display()));
        let mut have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have > it.size {
            let _ = std::fs::remove_file(&part);
            have = 0;
        }
        let mut req = agent.get(it.url);
        if have > 0 {
            req = req.set("Range", &format!("bytes={have}-"));
        }
        let resp = req.call().map_err(|e| anyhow!("{}: {e}", it.rel))?;
        let append = have > 0 && resp.status() == 206;
        let mut f = OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&part)?;
        let mut got = if append { have } else { 0 };
        let mut r = resp.into_reader();
        let mut buf = vec![0u8; 256 * 1024];
        let mut last = Instant::now();
        loop {
            let n = r.read(&mut buf).map_err(|e| anyhow!("{}: {e}", it.rel))?;
            if n == 0 {
                break;
            }
            f.write_all(&buf[..n])?;
            got += n as u64;
            if last.elapsed() > Duration::from_millis(300) {
                progress(done + got, total);
                last = Instant::now();
            }
        }
        f.flush()?;
        drop(f);
        if got != it.size {
            return Err(anyhow!("{} came down incomplete ({got} of {} bytes); it will resume next time", it.rel, it.size));
        }
        if it.url.ends_with(".tar.bz2") {
            unpack(dir, &part, &dest)?;
        } else {
            std::fs::rename(&part, &dest)?;
        }
        done += it.size;
        progress(done, total);
    }
    Ok(())
}
