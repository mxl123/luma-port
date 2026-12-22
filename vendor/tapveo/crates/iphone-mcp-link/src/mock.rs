//! In-memory transport for tests: a closure maps each sent line to the lines the "firmware"
//! answers with.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use crate::transport::LineTransport;

pub struct MockTransport<F: FnMut(&str) -> Vec<String> + Send> {
    handler: F,
    pending: VecDeque<String>,
    sends: usize,
    /// Simulate the link dying: after this many successful sends, reads fail.
    pub fail_after_sends: Option<usize>,
}

impl<F: FnMut(&str) -> Vec<String> + Send> MockTransport<F> {
    pub fn new(handler: F) -> Self {
        Self { handler, pending: VecDeque::new(), sends: 0, fail_after_sends: None }
    }
}

impl<F: FnMut(&str) -> Vec<String> + Send> LineTransport for MockTransport<F> {
    fn send_line(&mut self, line: &str) -> io::Result<()> {
        self.sends += 1;
        let out = (self.handler)(line);
        self.pending.extend(out);
        Ok(())
    }
    fn recv_line(&mut self, timeout: Duration) -> io::Result<Option<String>> {
        if let Some(n) = self.fail_after_sends {
            if self.sends >= n {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "mock link died"));
            }
        }
        match self.pending.pop_front() {
            Some(l) => Ok(Some(l)),
            None => {
                std::thread::sleep(timeout.min(Duration::from_millis(5)));
                Ok(None)
            }
        }
    }
    fn describe(&self) -> String {
        "mock".into()
    }
}
