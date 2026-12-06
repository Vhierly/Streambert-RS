use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::error::{CoreError, Result};

const DNS_HEADER_LEN: usize = 12;
const MAX_HOST_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;
const MAX_POINTER_JUMPS: usize = 16;
const CLASS_IN: u16 = 1;

/// Supported DNS record types for RFC 8484 queries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum RecordType {
    A = 1,
    Aaaa = 28,
}

/// Decoded DNS A or AAAA answer record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DnsAnswer {
    pub ip: IpAddr,
    pub ttl_secs: u32,
}

/// Encodes a standard RFC 1035 / RFC 8484 DNS query packet for `host` and `qtype`.
pub fn encode_query(id: u16, host: &str, qtype: RecordType) -> Result<Vec<u8>> {
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() || trimmed.len() > MAX_HOST_LEN {
        return Err(CoreError::Dns(format!(
            "invalid hostname length for DNS query: {}",
            host.len()
        )));
    }

    let mut labels: Vec<&[u8]> = Vec::new();
    for label in trimmed.split('.') {
        let bytes = label.as_bytes();
        if bytes.is_empty() || bytes.len() > MAX_LABEL_LEN {
            return Err(CoreError::Dns(
                "invalid DNS label length (must be 1..=63 bytes)".to_owned(),
            ));
        }
        if !label.is_ascii()
            || bytes
                .iter()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(CoreError::Dns(
                "invalid characters in DNS hostname".to_owned(),
            ));
        }
        labels.push(bytes);
    }

    let qname_len: usize = labels.iter().map(|l| 1 + l.len()).sum::<usize>() + 1;
    let mut packet = Vec::with_capacity(DNS_HEADER_LEN + qname_len + 4);

    // Header: ID, Flags (RD=1), QDCOUNT=1, ANCOUNT=0, NSCOUNT=0, ARCOUNT=0
    packet.extend_from_slice(&id.to_be_bytes());
    packet.extend_from_slice(&0x0100_u16.to_be_bytes());
    packet.extend_from_slice(&1_u16.to_be_bytes());
    packet.extend_from_slice(&0_u16.to_be_bytes());
    packet.extend_from_slice(&0_u16.to_be_bytes());
    packet.extend_from_slice(&0_u16.to_be_bytes());

    // Question section
    for label in labels {
        packet.push(label.len() as u8);
        packet.extend_from_slice(label);
    }
    packet.push(0);
    packet.extend_from_slice(&(qtype as u16).to_be_bytes());
    packet.extend_from_slice(&CLASS_IN.to_be_bytes());

    Ok(packet)
}

/// Decodes A and AAAA answer records from a DNS wire-format response packet.
pub fn decode_response(packet: &[u8]) -> Result<Vec<DnsAnswer>> {
    decode_response_inner(packet, None)
}

/// Decodes A and AAAA answer records and verifies the DNS transaction `id`.
pub fn decode_response_for_id(packet: &[u8], expected_id: u16) -> Result<Vec<DnsAnswer>> {
    decode_response_inner(packet, Some(expected_id))
}

fn decode_response_inner(packet: &[u8], expected_id: Option<u16>) -> Result<Vec<DnsAnswer>> {
    if packet.len() < DNS_HEADER_LEN {
        return Err(CoreError::Dns(
            "DNS response packet shorter than 12 bytes".to_owned(),
        ));
    }

    if let Some(expected) = expected_id {
        let actual_id = u16::from_be_bytes([packet[0], packet[1]]);
        if actual_id != expected {
            return Err(CoreError::Dns(format!(
                "DNS response transaction ID mismatch (expected {expected}, got {actual_id})"
            )));
        }
    }

    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    if (flags & 0x8000) == 0 {
        return Err(CoreError::Dns("DNS packet is not a response".to_owned()));
    }
    if (flags & 0x0200) != 0 {
        return Err(CoreError::Dns(
            "DNS response was truncated (TC=1)".to_owned(),
        ));
    }
    let rcode = flags & 0x000F;
    if rcode != 0 {
        return Err(CoreError::Dns(format!(
            "DNS response returned error RCODE {rcode}"
        )));
    }

    let qdcount = u16::from_be_bytes([packet[4], packet[5]]) as usize;
    let ancount = u16::from_be_bytes([packet[6], packet[7]]) as usize;

    let mut cursor = DNS_HEADER_LEN;
    for _ in 0..qdcount {
        cursor = skip_name(packet, cursor)?;
        if cursor + 4 > packet.len() {
            return Err(CoreError::Dns("truncated DNS question section".to_owned()));
        }
        cursor += 4;
    }

    let mut answers = Vec::new();
    for _ in 0..ancount {
        cursor = skip_name(packet, cursor)?;
        if cursor + 10 > packet.len() {
            return Err(CoreError::Dns("truncated DNS answer header".to_owned()));
        }

        let rtype = u16::from_be_bytes([packet[cursor], packet[cursor + 1]]);
        let rclass = u16::from_be_bytes([packet[cursor + 2], packet[cursor + 3]]);
        let ttl_secs = u32::from_be_bytes([
            packet[cursor + 4],
            packet[cursor + 5],
            packet[cursor + 6],
            packet[cursor + 7],
        ]);
        let rdlength = u16::from_be_bytes([packet[cursor + 8], packet[cursor + 9]]) as usize;
        cursor += 10;

        if cursor + rdlength > packet.len() {
            return Err(CoreError::Dns("truncated DNS answer rdata".to_owned()));
        }
        let rdata = &packet[cursor..cursor + rdlength];
        cursor += rdlength;

        if rclass != CLASS_IN {
            continue;
        }

        if rtype == RecordType::A as u16 && rdlength == 4 {
            let ip = IpAddr::V4(Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]));
            answers.push(DnsAnswer { ip, ttl_secs });
        } else if rtype == RecordType::Aaaa as u16 && rdlength == 16 {
            let octets: [u8; 16] = rdata
                .try_into()
                .map_err(|_| CoreError::Dns("invalid AAAA record length".to_owned()))?;
            answers.push(DnsAnswer {
                ip: IpAddr::V6(Ipv6Addr::from(octets)),
                ttl_secs,
            });
        }
    }

    Ok(answers)
}

fn skip_name(packet: &[u8], mut offset: usize) -> Result<usize> {
    let mut end_offset: Option<usize> = None;
    let mut visited = [0_usize; MAX_POINTER_JUMPS];
    let mut jumps = 0_usize;

    loop {
        if offset >= packet.len() {
            return Err(CoreError::Dns("truncated DNS domain name".to_owned()));
        }

        let len = packet[offset];
        if len == 0 {
            return Ok(end_offset.unwrap_or(offset + 1));
        }

        match len & 0xC0 {
            0xC0 => {
                if offset + 1 >= packet.len() {
                    return Err(CoreError::Dns(
                        "truncated DNS compression pointer".to_owned(),
                    ));
                }
                let ptr = (((len & 0x3F) as usize) << 8) | (packet[offset + 1] as usize);
                if ptr < DNS_HEADER_LEN || ptr >= offset {
                    return Err(CoreError::Dns(
                        "DNS compression pointer out of bounds".to_owned(),
                    ));
                }
                if jumps >= MAX_POINTER_JUMPS {
                    return Err(CoreError::Dns(
                        "DNS compression pointer jump limit exceeded".to_owned(),
                    ));
                }
                if visited[..jumps].contains(&ptr) {
                    return Err(CoreError::Dns(
                        "DNS compression pointer loop detected".to_owned(),
                    ));
                }
                if end_offset.is_none() {
                    end_offset = Some(offset + 2);
                }
                visited[jumps] = offset;
                jumps += 1;
                offset = ptr;
            }
            0x00 => {
                let next = offset + 1 + (len as usize);
                if next > packet.len() {
                    return Err(CoreError::Dns("truncated DNS label".to_owned()));
                }
                offset = next;
            }
            _ => {
                return Err(CoreError::Dns("invalid DNS label prefix".to_owned()));
            }
        }
    }
}
