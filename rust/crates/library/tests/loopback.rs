//! The example writer for a local model server, called the way the library calls it.

#[cfg(test)]
mod loopback {
    use std::fs;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::path::Path;
    use std::thread;
    use std::time::Duration;

    use library::media::PgProcessRunner;
    use library::writing::run_writer;
    use serde_json::{Value, json};

    /// Answers one request and returns its path and body.
    fn answer_once(server: &TcpListener, answer: &Value) -> (String, Value) {
        let (mut client, _) = server.accept().unwrap();
        let mut request = BufReader::new(client.try_clone().unwrap());
        let mut first = String::new();
        request.read_line(&mut first).unwrap();
        let mut length = 0;
        loop {
            let mut header = String::new();
            request.read_line(&mut header).unwrap();
            let Some((name, value)) = header.split_once(':') else {
                break;
            };
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        request.read_exact(&mut body).unwrap();

        let answer = answer.to_string();
        write!(
            client,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}",
            answer.len()
        )
        .unwrap();
        let path = first.split(' ').nth(1).unwrap().to_owned();
        (path, serde_json::from_slice(&body).unwrap())
    }

    /// The operator chooses the model. Nothing in a request can choose another one.
    #[test]
    fn the_example_writer_asks_the_model_that_the_operator_chose() {
        let home = tempfile::tempdir().unwrap();
        let tools = home.path().join("tools");
        fs::create_dir(&tools).unwrap();
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../examples/loopback_writer.py");
        fs::copy(example, tools.join("writer.py")).unwrap();
        let server = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = server.local_addr().unwrap().port();
        let settings = json!({"port": port, "model": "fixture"});
        fs::write(tools.join("writer.json"), settings.to_string()).unwrap();

        let schema = json!({"type": "object", "properties": {"test": {"type": "string"}}});
        let packet = json!({
            "stage": "draft",
            "schema": schema,
            "messages": [{"role": "user", "content": "test"}],
            "model": "ignored",
        });
        let spoken = json!({"test": "OK"});
        let reply = json!({"choices": [
            {"finish_reason": "stop", "message": {"content": spoken.to_string()}},
        ]});
        let model = thread::spawn(move || answer_once(&server, &reply));
        let limit = Duration::from_secs(20);
        let written = run_writer(home.path(), &packet, limit, &PgProcessRunner).unwrap();
        assert_eq!(written, spoken);

        let (path, body) = model.join().unwrap();
        assert_eq!(path, "/v1/chat/completions");
        assert_eq!(body["model"], "fixture");
        assert_eq!(body["messages"], packet["messages"]);
        assert_eq!(body["response_format"]["json_schema"]["schema"], schema);
    }
}
