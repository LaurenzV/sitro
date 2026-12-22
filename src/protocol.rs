use std::io::{self, Read, Write};

pub const HELLO: &[u8; 8] = b"SITRO-SV";
pub const VERSION: u32 = 1;
pub const MAX_FRAME: usize = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Hello {
    pub version: u32,
    pub slots: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    Render(RenderRequest),
    Versions { id: u64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct RenderRequest {
    pub id: u64,
    pub backend: String,
    pub scale: f32,
    pub pages: Vec<u32>,
    pub password: Option<String>,
    pub annotations: bool,
    pub timeout_ms: u64,
    pub pdf: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Response {
    Started {
        id: u64,
    },
    Page {
        id: u64,
        number: u32,
        png: Vec<u8>,
    },
    PageFailed {
        id: u64,
        number: u32,
        failure: Failure,
    },
    Done {
        id: u64,
        failure: Option<Failure>,
    },
    Versions {
        id: u64,
        text: String,
    },
}

impl Response {
    pub fn id(&self) -> u64 {
        match self {
            Response::Started { id }
            | Response::Page { id, .. }
            | Response::PageFailed { id, .. }
            | Response::Done { id, .. }
            | Response::Versions { id, .. } => *id,
        }
    }

    pub fn is_last(&self) -> bool {
        matches!(self, Response::Done { .. } | Response::Versions { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    Backend,
    Timeout,
    Crashed,
    Unsupported,
    Internal,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: FailureKind,
    pub message: String,
}

impl Failure {
    pub fn new(kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

pub fn write_hello(w: &mut impl Write, slots: u32) -> io::Result<()> {
    let mut body = HELLO.to_vec();
    body.extend_from_slice(&VERSION.to_le_bytes());
    body.extend_from_slice(&slots.to_le_bytes());
    write_frame(w, &body)
}

pub fn read_hello(r: &mut impl Read) -> io::Result<Hello> {
    let body = read_frame(r)?.ok_or_else(|| invalid("the server closed before greeting"))?;
    if body.len() != 16 || &body[..8] != HELLO {
        return Err(invalid("not a sitro server"));
    }
    Ok(Hello {
        version: u32::from_le_bytes(body[8..12].try_into().unwrap()),
        slots: u32::from_le_bytes(body[12..16].try_into().unwrap()),
    })
}

pub fn write_frame(w: &mut impl Write, body: &[u8]) -> io::Result<()> {
    if body.len() > MAX_FRAME {
        return Err(invalid("message too large"));
    }
    w.write_all(&(body.len() as u32).to_le_bytes())?;
    w.write_all(body)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut len = [0; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_FRAME {
        return Err(invalid("message too large"));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body)?;
    Ok(Some(body))
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::default();
        match self {
            Request::Render(r) => {
                e.u8(1);
                e.u64(r.id);
                e.str(&r.backend);
                e.f32(r.scale);
                e.u32(r.pages.len() as u32);
                for &page in &r.pages {
                    e.u32(page);
                }
                e.opt_str(r.password.as_deref());
                e.u8(r.annotations as u8);
                e.u64(r.timeout_ms);
                e.bytes(&r.pdf);
            }
            Request::Versions { id } => {
                e.u8(2);
                e.u64(*id);
            }
        }
        e.0
    }

    pub fn decode(body: &[u8]) -> io::Result<Self> {
        let mut d = Decoder(body);
        let request = match d.u8()? {
            1 => {
                let id = d.u64()?;
                let backend = d.str()?;
                let scale = d.f32()?;
                let count = d.u32()? as usize;
                if count > d.0.len() / 4 {
                    return Err(invalid("truncated message"));
                }
                let pages = (0..count).map(|_| d.u32()).collect::<io::Result<_>>()?;
                let password = d.opt_str()?;
                let annotations = d.u8()? != 0;
                let timeout_ms = d.u64()?;
                let pdf = d.bytes()?;
                Request::Render(RenderRequest {
                    id,
                    backend,
                    scale,
                    pages,
                    password,
                    annotations,
                    timeout_ms,
                    pdf,
                })
            }
            2 => Request::Versions { id: d.u64()? },
            _ => return Err(invalid("unknown request")),
        };
        d.finish()?;
        Ok(request)
    }
}

impl Response {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Encoder::default();
        match self {
            Response::Started { id } => {
                e.u8(1);
                e.u64(*id);
            }
            Response::Page { id, number, png } => {
                e.u8(2);
                e.u64(*id);
                e.u32(*number);
                e.bytes(png);
            }
            Response::PageFailed {
                id,
                number,
                failure,
            } => {
                e.u8(3);
                e.u64(*id);
                e.u32(*number);
                e.failure(failure);
            }
            Response::Done { id, failure } => {
                e.u8(4);
                e.u64(*id);
                match failure {
                    Some(failure) => {
                        e.u8(1);
                        e.failure(failure);
                    }
                    None => e.u8(0),
                }
            }
            Response::Versions { id, text } => {
                e.u8(5);
                e.u64(*id);
                e.str(text);
            }
        }
        e.0
    }

    pub fn decode(body: &[u8]) -> io::Result<Self> {
        let mut d = Decoder(body);
        let response = match d.u8()? {
            1 => Response::Started { id: d.u64()? },
            2 => Response::Page {
                id: d.u64()?,
                number: d.u32()?,
                png: d.bytes()?,
            },
            3 => Response::PageFailed {
                id: d.u64()?,
                number: d.u32()?,
                failure: d.failure()?,
            },
            4 => {
                let id = d.u64()?;
                let failure = match d.u8()? {
                    0 => None,
                    _ => Some(d.failure()?),
                };
                Response::Done { id, failure }
            }
            5 => Response::Versions {
                id: d.u64()?,
                text: d.str()?,
            },
            _ => return Err(invalid("unknown response")),
        };
        d.finish()?;
        Ok(response)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[derive(Default)]
struct Encoder(Vec<u8>);

impl Encoder {
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }

    fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn f32(&mut self, v: f32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }

    fn bytes(&mut self, v: &[u8]) {
        self.u32(v.len() as u32);
        self.0.extend_from_slice(v);
    }

    fn str(&mut self, v: &str) {
        self.bytes(v.as_bytes());
    }

    fn opt_str(&mut self, v: Option<&str>) {
        match v {
            Some(v) => {
                self.u8(1);
                self.str(v);
            }
            None => self.u8(0),
        }
    }

    fn failure(&mut self, f: &Failure) {
        self.u8(match f.kind {
            FailureKind::Backend => 1,
            FailureKind::Timeout => 2,
            FailureKind::Crashed => 3,
            FailureKind::Unsupported => 4,
            FailureKind::Internal => 5,
        });
        self.str(&f.message);
    }
}

struct Decoder<'a>(&'a [u8]);

impl Decoder<'_> {
    fn take(&mut self, n: usize) -> io::Result<&[u8]> {
        if self.0.len() < n {
            return Err(invalid("truncated message"));
        }
        let (head, tail) = self.0.split_at(n);
        self.0 = tail;
        Ok(head)
    }

    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn f32(&mut self) -> io::Result<f32> {
        Ok(f32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn bytes(&mut self) -> io::Result<Vec<u8>> {
        let len = self.u32()? as usize;
        Ok(self.take(len)?.to_vec())
    }

    fn str(&mut self) -> io::Result<String> {
        String::from_utf8(self.bytes()?).map_err(|_| invalid("invalid UTF-8"))
    }

    fn opt_str(&mut self) -> io::Result<Option<String>> {
        Ok(match self.u8()? {
            0 => None,
            _ => Some(self.str()?),
        })
    }

    fn failure(&mut self) -> io::Result<Failure> {
        let kind = match self.u8()? {
            1 => FailureKind::Backend,
            2 => FailureKind::Timeout,
            3 => FailureKind::Crashed,
            4 => FailureKind::Unsupported,
            _ => FailureKind::Internal,
        };
        Ok(Failure::new(kind, self.str()?))
    }

    fn finish(&self) -> io::Result<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(invalid("trailing bytes in message"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let request = Request::Render(RenderRequest {
            id: 7,
            backend: "mupdf".into(),
            scale: 1.5,
            pages: vec![1, 3],
            password: Some("secret".into()),
            annotations: false,
            timeout_ms: 2500,
            pdf: b"%PDF-1.7".to_vec(),
        });
        assert_eq!(Request::decode(&request.encode()).unwrap(), request);

        let responses = [
            Response::Started { id: 7 },
            Response::Page {
                id: 7,
                number: 3,
                png: vec![1, 2, 3],
            },
            Response::PageFailed {
                id: 7,
                number: 1,
                failure: Failure::new(FailureKind::Backend, "broken"),
            },
            Response::Done {
                id: 7,
                failure: Some(Failure::new(FailureKind::Timeout, "too slow")),
            },
            Response::Versions {
                id: 8,
                text: "mupdf 1".into(),
            },
        ];
        let mut framed = Vec::new();
        write_hello(&mut framed, 6).unwrap();
        for response in &responses {
            write_frame(&mut framed, &response.encode()).unwrap();
        }
        let mut reader = framed.as_slice();
        assert_eq!(
            read_hello(&mut reader).unwrap(),
            Hello {
                version: VERSION,
                slots: 6
            }
        );
        for response in &responses {
            let body = read_frame(&mut reader).unwrap().unwrap();
            assert_eq!(&Response::decode(&body).unwrap(), response);
        }
        assert!(read_frame(&mut reader).unwrap().is_none());
    }

    #[test]
    fn rejects_malformed_messages() {
        assert!(Request::decode(&[1, 0, 0]).is_err());
        assert!(Request::decode(&[9]).is_err());
        let mut huge_count = vec![1];
        huge_count.extend_from_slice(&7u64.to_le_bytes());
        huge_count.extend_from_slice(&5u32.to_le_bytes());
        huge_count.extend_from_slice(b"mupdf");
        huge_count.extend_from_slice(&1f32.to_le_bytes());
        huge_count.extend_from_slice(&u32::MAX.to_le_bytes());
        assert!(Request::decode(&huge_count).is_err());
    }
}
