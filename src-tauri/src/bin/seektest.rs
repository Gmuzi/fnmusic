/* 临时诊断程序：验证 NAS 上的 FLAC 流能不能真正 seek。
   只读，不改任何数据。用 cargo run --release --bin seektest 跑。 */

use rodio::{Decoder, Source};
use std::io::{Read, Seek, SeekFrom};
use std::time::Duration;

pub trait ReadSeek: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> ReadSeek for T {}

struct RangeReader {
    url: String,
    auth: String,
    total: u64,
    pos: u64,
    buf_start: u64,
    buf: Vec<u8>,
    chunk: u64,
    client: reqwest::blocking::Client,
}

impl RangeReader {
    fn new(url: String, auth: String) -> Result<Self, String> {
        let client = reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|e| e.to_string())?;
        let mut r = RangeReader { url, auth, total: 0, pos: 0, buf_start: 0, buf: Vec::new(), chunk: 384 * 1024, client };
        r.total = r.probe_total()?;
        Ok(r)
    }

    fn build(&self, range: &str) -> Result<reqwest::blocking::Response, String> {
        self.client
            .get(&self.url)
            .header("Range", range)
            .header("Authorization", self.auth.clone())
            .send()
            .map_err(|e| e.to_string())
    }

    fn probe_total(&mut self) -> Result<u64, String> {
        let resp = self.build("bytes=0-0")?;
        if resp.status().as_u16() == 206 {
            if let Some(cr) = resp.headers().get("content-range") {
                if let Ok(s) = cr.to_str() {
                    if let Some(i) = s.rfind('/') {
                        if let Ok(n) = s[i + 1..].trim().parse::<u64>() {
                            return Ok(n);
                        }
                    }
                }
            }
        }
        Ok(0)
    }

    fn fetch_at(&mut self, pos: u64) -> std::io::Result<()> {
        let range = format!("bytes={}-{}", pos, pos + self.chunk - 1);
        let mut resp = self.build(&range).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        if resp.status().as_u16() >= 400 {
            return Err(std::io::Error::new(std::io::ErrorKind::Other, format!("range 失败 {}", resp.status())));
        }
        let mut buf = Vec::with_capacity(self.chunk as usize);
        (&mut resp).take(self.chunk).read_to_end(&mut buf)?;
        if buf.is_empty() {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof"));
        }
        self.buf_start = pos;
        self.buf = buf;
        Ok(())
    }
}

impl Read for RangeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() { return Ok(0); }
        if self.total > 0 && self.pos >= self.total { return Ok(0); }
        let in_buf = self.pos >= self.buf_start && self.pos < self.buf_start + self.buf.len() as u64;
        if !in_buf { self.fetch_at(self.pos)?; }
        let off = (self.pos - self.buf_start) as usize;
        if off >= self.buf.len() { return Ok(0); }
        let n = std::cmp::min(out.len(), self.buf.len() - off);
        out[..n].copy_from_slice(&self.buf[off..off + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let target = match from {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                if self.total == 0 { return Err(std::io::Error::new(std::io::ErrorKind::Other, "no total")); }
                self.total as i64 + d
            }
        };
        if target < 0 { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "neg")); }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

fn main() {
    // 参数：url user pass [seek秒]
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 4 {
        println!("用法: seektest <url> <user> <pass> [秒]");
        return;
    }
    let url = a[1].clone();
    let user = a[2].clone();
    let pass = a[3].clone();
    let secs: f64 = a.get(4).and_then(|s| s.parse().ok()).unwrap_or(60.0);

    let auth = format!("Basic {}", base64(&user, &pass));
    let reader = match RangeReader::new(url.clone(), auth) {
        Ok(r) => r,
        Err(e) => { println!("RangeReader 失败: {}", e); return; }
    };
    println!("总字节: {}", reader.total);

    let mut dec = match Decoder::new(reader) {
        Ok(d) => d,
        Err(e) => { println!("解码器打开失败: {}", e); return; }
    };
    println!("总时长: {:?}", dec.total_duration());

    match dec.try_seek(Duration::from_secs_f64(secs)) {
        Ok(()) => {
            println!("try_seek({}s) => Ok", secs);
            // 再读一点，看解码是否还活着
            let mut n = 0usize;
            for s in dec.by_ref().take(4000) {
                let _ = s;
                n += 1;
            }
            println!("seek 后成功解出 {} 个采样", n);
        }
        Err(e) => println!("try_seek({}s) => Err {:?}", secs, e),
    }
}

fn base64(u: &str, p: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let raw = format!("{}:{}", u, p);
    let b = raw.as_bytes();
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | (*c.get(2).unwrap_or(&0) as u32);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}