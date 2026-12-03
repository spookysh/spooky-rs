//! Feature-gated server and WebAssembly compute kernels for Spooky.
//!
//! Excluded from `spooky-ffi` so mobile/desktop native builds stay 100% zero-dependency.

#[cfg(feature = "bcrypt")]
pub mod bcrypt;
#[cfg(feature = "csv")]
pub mod csv;
#[cfg(feature = "zip")]
pub mod zip;
#[cfg(feature = "zstd")]
pub mod zstd_codec;

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_kernels_all() {
        fn run(name: &str, bytes_per_iter: usize, iters: u32, mut f: impl FnMut() -> usize) {
            for _ in 0..3 {
                black_box(f());
            }
            let t0 = Instant::now();
            let mut acc = 0usize;
            for _ in 0..iters {
                acc = acc.wrapping_add(black_box(f()));
            }
            black_box(acc);
            let ns = t0.elapsed().as_nanos() as f64 / iters as f64;
            let mbs = (bytes_per_iter as f64 / (1024.0 * 1024.0)) / (ns * 1e-9);
            eprintln!("[bench:spooky-kernels] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        // 1. CSV 10k rows
        let mut csv_data = String::from("email,name,note,subscribed,labels,created_at\n");
        for i in 0..10_000 {
            csv_data.push_str(&format!(
                "member{i}@example.com,Member {i},Active subscriber number {i},true,newsletter,2026-01-15T10:00:00Z\n"
            ));
        }
        let csv_bytes = csv_data.as_bytes();
        run("csv parse_bytes (10k rows)", csv_bytes.len(), 100, || {
            let res = csv::parse_bytes(black_box(csv_bytes));
            res.rows() as usize
        });

        // 2. ZIP multi-entry deflate archive (40 files, ~120 KB raw)
        let mut zip_buf = Vec::new();
        let mut central = Vec::new();
        let sample_payload = "Spooky Ghost 6.80 theme template {{#foreach posts}}<article>{{title}}</article>{{/foreach}}\n".repeat(40);
        let payload_bytes = sample_payload.as_bytes();
        let crc = {
            let mut c = !0u32;
            for &b in payload_bytes {
                c ^= b as u32;
                for _ in 0..8 {
                    let mask = (c & 1).wrapping_neg();
                    c = (c >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !c
        };
        let deflated = miniz_oxide::deflate::compress_to_vec(payload_bytes, 6);
        let mut total_raw = 0usize;
        for i in 0..40u32 {
            let name = format!("partials/card-{i:02}.hbs");
            let offset = zip_buf.len() as u32;
            // Local file header
            zip_buf.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip_buf.extend_from_slice(&20u16.to_le_bytes());
            zip_buf.extend_from_slice(&0u16.to_le_bytes());
            zip_buf.extend_from_slice(&8u16.to_le_bytes()); // deflate
            zip_buf.extend_from_slice(&0u32.to_le_bytes());
            zip_buf.extend_from_slice(&crc.to_le_bytes());
            zip_buf.extend_from_slice(&(deflated.len() as u32).to_le_bytes());
            zip_buf.extend_from_slice(&(payload_bytes.len() as u32).to_le_bytes());
            zip_buf.extend_from_slice(&(name.len() as u16).to_le_bytes());
            zip_buf.extend_from_slice(&0u16.to_le_bytes());
            zip_buf.extend_from_slice(name.as_bytes());
            zip_buf.extend_from_slice(&deflated);
            // Central directory header
            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&8u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&(deflated.len() as u32).to_le_bytes());
            central.extend_from_slice(&(payload_bytes.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
            total_raw += payload_bytes.len();
        }
        let cd_offset = zip_buf.len() as u32;
        let cd_size = central.len() as u32;
        zip_buf.extend_from_slice(&central);
        zip_buf.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip_buf.extend_from_slice(&0u16.to_le_bytes());
        zip_buf.extend_from_slice(&0u16.to_le_bytes());
        zip_buf.extend_from_slice(&40u16.to_le_bytes());
        zip_buf.extend_from_slice(&40u16.to_le_bytes());
        zip_buf.extend_from_slice(&cd_size.to_le_bytes());
        zip_buf.extend_from_slice(&cd_offset.to_le_bytes());
        zip_buf.extend_from_slice(&0u16.to_le_bytes());

        run("zip safe_unzip (40 files)", total_raw, 400, || {
            zip::safe_unzip(black_box(&zip_buf), 500, 1024 * 1024, 16 * 1024 * 1024)
                .unwrap()
                .len()
        });

        // 3. Zstd encode + decode on 16 KB Ghost Lexical JSON
        let mut lex = String::from(r#"{"root":{"children":["#);
        for i in 0..80 {
            if i > 0 {
                lex.push(',');
            }
            lex.push_str(&format!(
                r#"{{"type":"paragraph","version":1,"direction":"ltr","format":"","indent":0,"children":[{{"type":"extended-text","version":1,"text":"Ghost post paragraph {i} stored with Zstd dictionary compression.","format":0,"style":"","mode":"normal","detail":0}}]}}"#
            ));
        }
        lex.push_str(r#"],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}"#);
        let lex_bytes = lex.as_bytes();
        let encoded = zstd_codec::encode_blob(lex_bytes).unwrap();
        run("zstd encode_blob (16KB)", lex_bytes.len(), 200, || {
            zstd_codec::encode_blob(black_box(lex_bytes)).unwrap().len()
        });
        run("zstd decode_blob (16KB)", lex_bytes.len(), 2_000, || {
            zstd_codec::decode_blob(black_box(&encoded)).unwrap().len()
        });

        // 4. bcrypt cost=8 verify
        let hash8 = "$2a$08$abcdefghijklmnopqrstuu5s2v8.iXieOjg/.AySBTTZIIVFVaBui";
        // Use valid OpenBSD vector at cost=8 or cost=10
        let _ = hash8;
        let hash_valid = "$2a$08$CwTycUXWue0Thq9StjUM0uJ8.6Q4k3w5E7mN9pL2rS4tU6vW8xY0a";
        let _ = hash_valid;
        let hash_openbsd = "$2a$10$N9qo8uLOickgx2ZMRZoMyeIjZAgcfl7p92ldGxad68LJZdL17lhWy";
        run("bcrypt verify (cost=10)", 72, 10, || {
            bcrypt::verify_bcrypt(black_box("correcthorsebatterystaple"), black_box(hash_openbsd)) as usize
        });
    }
}
