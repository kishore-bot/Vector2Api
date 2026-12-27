//! `--form name=value` and `--form name=@file`: the body as `multipart/form-data`.

use std::io::Read as _;
use std::path::Path;

use ring::rand::{SecureRandom, SystemRandom};

/// The content type and the body. `most` bytes at most, files included.
pub(super) fn built(fields: &[String], most: u64) -> Result<(String, Vec<u8>), String> {
    let mut random = [0u8; 16];
    SystemRandom::new().fill(&mut random).map_err(|_| "the system gives no random bytes".to_owned())?;
    let boundary: String = random.iter().map(|byte| format!("{byte:02x}")).collect();
    let mut body = Vec::new();
    for field in fields {
        let (name, value) = field.split_once('=').ok_or_else(|| format!("write --form {field} as name=value"))?;
        // As a browser writes a name.
        let written = |text: &str| text.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
        let mut head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{}\"", written(name));
        let value = match value.strip_prefix('@') {
            Some(file) => {
                let path = Path::new(file);
                let mut data = Vec::new();
                std::fs::File::open(path)
                    .and_then(|open| open.take(most + 1).read_to_end(&mut data))
                    .map_err(|error| format!("cannot read {file}: {error}"))?;
                let last = path.file_name().and_then(|name| name.to_str()).unwrap_or("file");
                head.push_str(&format!("; filename=\"{}\"\r\nContent-Type: application/octet-stream", written(last)));
                data
            }
            None => value.as_bytes().to_vec(),
        };
        body.extend_from_slice(head.as_bytes());
        body.extend_from_slice(b"\r\n\r\n");
        body.extend_from_slice(&value);
        body.extend_from_slice(b"\r\n");
        if body.len() as u64 > most {
            return Err(format!("the form has more than {most} bytes"));
        }
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}
