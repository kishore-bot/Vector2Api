use vector2_sdk::{self as sdk, Output, Status};

fn transform(data: &[u8], output: &mut Output<'_>) -> Status {
    assert_ne!(data, b"!", "fixture panic");
    let status = output.write(b"Rust:");
    if status == sdk::OK {
        output.write(data)
    } else {
        status
    }
}

vector2_sdk::export_extension!(transform);
