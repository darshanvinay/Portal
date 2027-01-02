//! Pairing with a device on the same network, by comparing a code.
//!
//! While the pairing screen is open, a device announces its name on the local
//! network and lists the others that do the same. Anyone on the network could
//! announce any name, so a name alone proves nothing. Both devices therefore
//! show a code that depends on the two keys in use, and the users compare them.
//!
//! Each side adds a random number to the code. The caller first sends only a
//! hash of its number and reveals it after it has seen the other one. Someone in
//! the middle can't try out numbers until both codes match by chance.

use std::collections::BTreeMap;

use iroh::address_lookup::{AddressLookup, EndpointData, UserData};
use iroh_mdns_address_lookup::{DiscoveryEvent, MdnsAddressLookup};
use n0_future::StreamExt;
use serde::{Deserialize, Serialize};

use super::*;
use crate::protocol::NEAR_ALPN;

/// Separates Portal from other programs that use the same library.
const SERVICE: &str = "portal-app";
/// How often to check whether this device's addresses have changed.
const ANNOUNCE_EVERY: Duration = Duration::from_secs(5);

/// A device on this network whose pairing screen is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nearby {
    pub id: EndpointId,
    pub name: String,
}

/// Exists while the pairing screen is open.
pub(super) struct Lookout {
    found: BTreeMap<EndpointId, (String, EndpointAddr)>,
    /// Whether a code is being compared. Only one at a time, so that the user
    /// never has to tell two apart.
    busy: bool,
    task: Option<AbortHandle>,
}

impl Drop for Lookout {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Introduction {
    /// The caller's hash, or the other device's random number.
    value: [u8; 32],
    name: String,
    addr: EndpointAddr,
}

#[derive(Serialize, Deserialize)]
struct Reveal {
    number: [u8; 32],
}

#[derive(Serialize, Deserialize)]
struct Verdict {
    matches: bool,
}

impl Node {
    /// Makes this device visible on the local network, and looks for others.
    /// Changes to the list arrive as [`Event::NearbyChanged`].
    pub fn start_nearby(&self) {
        let mut lookout = lock(&self.0.lookout);
        if lookout.is_some() {
            return;
        }
        let _guard = self.0.runtime.enter();
        // Without this the list stays empty, and pairing by link still works.
        let task = match MdnsAddressLookup::builder()
            .service_name(SERVICE)
            .build(self.id())
        {
            Ok(mdns) => Some(tokio::spawn(self.clone().look_around(mdns)).abort_handle()),
            Err(e) => {
                tracing::warn!("could not look for nearby devices: {e:#}");
                None
            }
        };
        *lookout = Some(Lookout {
            found: BTreeMap::new(),
            busy: false,
            task,
        });
    }

    pub fn stop_nearby(&self) {
        *lock(&self.0.lookout) = None;
    }

    /// The devices that can be paired with now.
    pub fn nearby(&self) -> Result<Vec<Nearby>> {
        let paired = self.0.trust.all()?;
        let lookout = lock(&self.0.lookout);
        let found = lookout.iter().flat_map(|l| &l.found);
        Ok(found
            .filter(|(id, _)| !paired.iter().any(|p| p.id == **id))
            .map(|(id, (name, _))| Nearby {
                id: *id,
                name: name.clone(),
            })
            .collect())
    }

    /// Pairs with a device from [`Self::nearby`]. Both users get an
    /// [`Event::PairRequest`] with the same code. Returns the device's name.
    pub async fn pair_nearby(&self, id: EndpointId) -> Result<String> {
        let addr = lock(&self.0.lookout)
            .as_ref()
            .and_then(|l| l.found.get(&id))
            .map(|(_, addr)| addr.clone())
            .context("that device is no longer nearby")?;
        self.pair_at(addr).await
    }

    /// Like [`Self::pair_nearby`], for a known address.
    pub async fn pair_at(&self, addr: EndpointAddr) -> Result<String> {
        let id = addr.id;
        let _turn = self.take_turn()?;
        let conn = timeout(
            NETWORK_TIMEOUT,
            self.0.endpoint.connect(addr.clone(), NEAR_ALPN),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .context("could not reach the other device. Keep its pairing screen open")?;

        let number = random()?;
        let (mut send, mut recv, theirs) = timeout(NETWORK_TIMEOUT, async {
            let (mut send, mut recv) = conn.open_bi().await?;
            write_frame(&mut send, &self.introduction(hash(self.id(), &number))).await?;
            let theirs = read_frame::<Introduction>(&mut recv).await?;
            write_frame(&mut send, &Reveal { number }).await?;
            anyhow::Ok((send, recv, theirs))
        })
        .await
        .context("the other device did not answer")?
        .context("the other device is busy. Try again in a moment")?;

        let code = code(self.id(), id, &number, &theirs.value);
        let name = clean_name(&theirs.name);
        self.compare(&conn, &mut send, &mut recv, &name, code, theirs.addr)
            .await?;
        conn.close(CLOSE_DONE, b"done");
        Ok(name)
    }

    pub(super) async fn answer_nearby(&self, conn: &Connection) -> Result<()> {
        // Also refuses everyone while the pairing screen is closed.
        let _turn = self.take_turn()?;
        let number = random()?;
        let (mut send, mut recv, theirs, reveal) = timeout(NETWORK_TIMEOUT, async {
            let (mut send, mut recv) = conn.accept_bi().await?;
            let theirs = read_frame::<Introduction>(&mut recv).await?;
            write_frame(&mut send, &self.introduction(number)).await?;
            let reveal = read_frame::<Reveal>(&mut recv).await?;
            anyhow::Ok((send, recv, theirs, reveal))
        })
        .await??;
        let id = conn.remote_id();
        ensure!(
            hash(id, &reveal.number) == theirs.value,
            "the other device changed its number"
        );
        let code = code(id, self.id(), &reveal.number, &number);
        let name = clean_name(&theirs.name);
        self.compare(conn, &mut send, &mut recv, &name, code, theirs.addr)
            .await?;
        // The caller closes the connection once it has read everything.
        let _ = timeout(NETWORK_TIMEOUT, conn.closed()).await;
        Ok(())
    }

    /// Asks both users whether the codes match, and trusts the device if they do.
    async fn compare(
        &self,
        conn: &Connection,
        send: &mut SendStream,
        recv: &mut RecvStream,
        name: &str,
        code: String,
        addr: EndpointAddr,
    ) -> Result<()> {
        let (reply, answer) = oneshot::channel();
        self.emit(Event::PairRequest {
            name: name.into(),
            code: Some(code),
            reply,
        });
        let here = async {
            let matches = answer.await.unwrap_or(false);
            write_frame(send, &Verdict { matches }).await?;
            send.finish()?;
            ensure!(matches, "pairing was cancelled");
            Ok(())
        };
        let there = async {
            let verdict = read_frame::<Verdict>(recv).await;
            let verdict = verdict.context("the other device went away")?;
            ensure!(verdict.matches, "the other device declined");
            Ok(())
        };
        // Stops at the first "no", which also takes the question off the screen.
        let both = async { tokio::try_join!(here, there) };
        match timeout(APPROVAL_TIME, both).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                // Lets a "no" arrive before the connection closes.
                let _ = timeout(Duration::from_secs(1), conn.closed()).await;
                return Err(e);
            }
            Err(_) => bail!("nobody confirmed the code in time"),
        }
        // Use the ID that the connection proved, not the one in the message.
        let id = conn.remote_id();
        self.trust(id, name, &EndpointAddr::from_parts(id, addr.addrs))
    }

    fn introduction(&self, value: [u8; 32]) -> Introduction {
        Introduction {
            value,
            name: self.0.name.clone(),
            addr: self.0.endpoint.addr(),
        }
    }

    fn take_turn(&self) -> Result<Turn> {
        let mut lookout = lock(&self.0.lookout);
        let lookout = lookout.as_mut().context("the pairing screen is closed")?;
        ensure!(!lookout.busy, "another device is being paired right now");
        lookout.busy = true;
        Ok(Turn(self.clone()))
    }

    async fn look_around(self, mdns: MdnsAddressLookup) {
        let announce = async {
            loop {
                let mut data = EndpointData::from_iter(self.0.endpoint.addr().addrs);
                let mut name = self.0.name.clone();
                name.truncate(name.floor_char_boundary(UserData::MAX_LENGTH));
                data.set_user_data(name.parse().ok());
                mdns.publish(&data);
                sleep(ANNOUNCE_EVERY).await;
            }
        };
        let listen = async {
            let mut events = mdns.subscribe().await;
            while let Some(event) = events.next().await {
                match event {
                    DiscoveryEvent::Discovered { endpoint_info, .. } => {
                        let id = endpoint_info.endpoint_id;
                        let Some(name) = endpoint_info.data.user_data() else {
                            continue;
                        };
                        let name = clean_name(name.as_ref());
                        let addr = endpoint_info.to_endpoint_addr();
                        if id != self.id() {
                            self.change_found(|found| _ = found.insert(id, (name, addr)));
                        }
                    }
                    DiscoveryEvent::Expired { endpoint_id } => {
                        self.change_found(|found| _ = found.remove(&endpoint_id));
                    }
                    _ => {}
                }
            }
        };
        tokio::join!(announce, listen);
    }

    fn change_found(&self, change: impl FnOnce(&mut BTreeMap<EndpointId, (String, EndpointAddr)>)) {
        if let Some(lookout) = lock(&self.0.lookout).as_mut() {
            change(&mut lookout.found);
        }
        self.emit(Event::NearbyChanged);
    }
}

/// Held while comparing a code.
struct Turn(Node);

impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(lookout) = lock(&self.0.0.lookout).as_mut() {
            lookout.busy = false;
        }
    }
}

fn random() -> Result<[u8; 32]> {
    let mut number = [0; 32];
    getrandom::fill(&mut number).map_err(|e| anyhow!("no secure random numbers: {e}"))?;
    Ok(number)
}

fn hash(caller: EndpointId, number: &[u8; 32]) -> [u8; 32] {
    let message = [caller.as_bytes().as_slice(), number].concat();
    blake3::derive_key("portal 2027-01-02 nearby commitment", &message)
}

/// Six digits, such as "402 913".
fn code(caller: EndpointId, other: EndpointId, number: &[u8; 32], others: &[u8; 32]) -> String {
    let message = [
        caller.as_bytes().as_slice(),
        other.as_bytes(),
        number,
        others,
    ]
    .concat();
    let key = blake3::derive_key("portal 2027-01-02 nearby code", &message);
    let (first, _) = key.split_first_chunk::<8>().expect("a key has 32 bytes");
    let number = u64::from_le_bytes(*first) % 1_000_000;
    format!("{:03} {:03}", number / 1000, number % 1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_depends_on_everything() {
        let [a, b] = [1, 2].map(|n| SecretKey::from_bytes(&[n; 32]).public());
        let (x, y) = ([1; 32], [2; 32]);
        let right = code(a, b, &x, &y);
        assert_eq!(right.len(), 7);
        for wrong in [code(b, a, &x, &y), code(a, b, &y, &y), code(a, b, &x, &x)] {
            assert_ne!(right, wrong);
        }
        assert_ne!(hash(a, &x), hash(b, &x));
    }
}
