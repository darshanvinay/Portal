//! Sharing open tabs, directly with connected devices and through the mailbox
//! with the ones that are off.

use serde::{Deserialize, Serialize};

use super::*;
use crate::mailbox::Written;

/// The shortest time between two writes to the mailbox.
const UPLOAD_EVERY: Duration = Duration::from_secs(10);
/// How often to look for newer tabs of devices that are offline.
const DOWNLOAD_EVERY: Duration = Duration::from_secs(60);
const MAX_UPLOAD_DELAY: Duration = Duration::from_secs(60);

/// This device's open tabs.
#[derive(Default)]
pub(super) struct OpenTabs {
    /// The tabs and when they changed. Unknown until Chrome connects.
    tabs: Option<(Workspace, Instant)>,
    /// Goes up with every change, and when sharing is turned on or off.
    version: u64,
    /// The version that the mailbox has.
    uploaded: u64,
}

/// What a mailbox holds.
#[derive(Serialize, Deserialize)]
struct OnlineCopy {
    /// Nothing if the device no longer shares its tabs.
    workspace: Option<Workspace>,
    /// Unix seconds.
    changed: i64,
}

impl OpenTabs {
    fn new_version(&mut self) {
        let now = u64::try_from(now()).unwrap_or(0) * 1000;
        self.version = now.max(self.version + 1);
    }
}

impl Node {
    pub(super) fn start_tabs(&self) -> Result<()> {
        if !self.shares_tabs()? {
            // Repeats this in case Portal was closed before it could say so.
            lock(&self.0.open_tabs).new_version();
            self.0.upload.notify_one();
        }
        if let Some(server) = &self.0.mailbox {
            let upload = tokio::spawn(self.clone().upload_loop(server.clone()));
            let download = tokio::spawn(self.clone().download_loop(server.clone()));
            lock(&self.0.tab_tasks).extend([upload.abort_handle(), download.abort_handle()]);
        }
        Ok(())
    }

    /// Tells the other devices which tabs are open here, so that they can open
    /// them while this device is off.
    pub fn share_tabs(&self, workspace: Workspace) -> Result<()> {
        let Some(workspace) = workspace.shortened() else {
            // Chrome has no pages open, or is closing. The last tabs are worth more.
            return Ok(());
        };
        {
            let mut open = lock(&self.0.open_tabs);
            if open.tabs.as_ref().is_some_and(|(old, _)| *old == workspace) {
                return Ok(());
            }
            open.tabs = Some((workspace, Instant::now()));
            open.new_version();
        }
        self.announce_tabs()
    }

    pub fn shares_tabs(&self) -> Result<bool> {
        self.0.trust.shares_tabs()
    }

    /// Turning this off also makes the other devices forget the tabs, at once or
    /// when they are next online.
    pub fn set_shares_tabs(&self, share: bool) -> Result<()> {
        self.0.trust.set_shares_tabs(share)?;
        lock(&self.0.open_tabs).new_version();
        self.announce_tabs()
    }

    /// The open tabs of every device that shares them.
    pub fn saved_tabs(&self) -> Result<Vec<SavedTabs>> {
        self.0.trust.saved_tabs()
    }

    /// Whether there is a server for the online copy.
    pub fn has_mailbox(&self) -> bool {
        self.0.mailbox.is_some()
    }

    /// Looks for newer tabs now, because the user is about to look at them.
    pub fn refresh_tabs(&self) {
        self.0.download.notify_one();
    }

    fn announce_tabs(&self) -> Result<()> {
        if let Some(message) = self.tabs_message()? {
            self.tell_all(&message);
            self.0.upload.notify_one();
        }
        Ok(())
    }

    fn tell_all(&self, message: &Message) {
        for session in lock(&self.0.sessions).values() {
            let _ = session.outbox.try_send(message.clone());
        }
    }

    /// Nothing if the tabs aren't known yet, because Chrome hasn't connected.
    pub(super) fn tabs_message(&self) -> Result<Option<Message>> {
        let shares = self.shares_tabs()?;
        let open = lock(&self.0.open_tabs);
        let (workspace, age) = match &open.tabs {
            _ if !shares => (None, 0),
            Some((workspace, changed)) => (Some(workspace.clone()), changed.elapsed().as_secs()),
            None => return Ok(None),
        };
        Ok(Some(Message::OpenTabs {
            workspace,
            age,
            version: open.version,
        }))
    }

    // --- The online copy ---

    /// Moves to a new mailbox, so that a removed device can't read this one's
    /// tabs any more.
    pub(super) fn change_mailbox(&self) -> Result<()> {
        let old = self.0.trust.own_mailbox()?;
        let address = self.0.trust.replace_own_mailbox()?.address();
        self.tell_all(&Message::Mailbox { address });
        let version = {
            let mut open = lock(&self.0.open_tabs);
            open.uploaded = 0;
            open.new_version();
            open.version
        };
        self.announce_tabs()?;
        if let Some(server) = self.0.mailbox.clone() {
            let empty = OnlineCopy {
                workspace: None,
                changed: now(),
            };
            tokio::spawn(async move {
                if let Err(e) = server.write(&old, version, &empty).await {
                    tracing::warn!("could not empty the old mailbox: {e:#}");
                }
            });
        }
        Ok(())
    }

    async fn upload_loop(self, server: Server) {
        loop {
            self.0.upload.notified().await;
            let mut delay = UPLOAD_EVERY;
            while let Err(e) = self.upload(&server).await {
                tracing::info!("could not store the open tabs online: {e:#}");
                sleep(delay).await;
                delay = (delay * 2).min(MAX_UPLOAD_DELAY);
            }
            sleep(UPLOAD_EVERY).await;
        }
    }

    /// Writes the online copy, unless it is up to date.
    async fn upload(&self, server: &Server) -> Result<()> {
        // Without another device, nobody could read it.
        if self.0.trust.all()?.is_empty() {
            return Ok(());
        }
        let owner = self.0.trust.own_mailbox()?;
        let Some(Message::OpenTabs {
            workspace,
            age,
            version,
        }) = self.tabs_message()?
        else {
            return Ok(());
        };
        if lock(&self.0.open_tabs).uploaded >= version {
            return Ok(());
        }
        let copy = OnlineCopy {
            workspace,
            changed: now().saturating_sub_unsigned(age),
        };
        match server.write(&owner, version, &copy).await? {
            Written::Yes => {
                // The mailbox may have changed while this was on its way.
                if self.0.trust.own_mailbox()?.address() == owner.address() {
                    lock(&self.0.open_tabs).uploaded = version;
                }
                Ok(())
            }
            Written::TooOld(newest) => {
                // This device's clock was set back.
                let mut open = lock(&self.0.open_tabs);
                open.version = open.version.max(newest.saturating_add(1));
                bail!("the mailbox has a later time")
            }
        }
    }

    /// Stores the last changes before Portal closes.
    pub(super) async fn finish_upload(&self) {
        for task in lock(&self.0.tab_tasks).drain(..) {
            task.abort();
        }
        if let Some(server) = &self.0.mailbox {
            let _ = timeout(Duration::from_secs(3), self.upload(server)).await;
        }
    }

    async fn download_loop(self, server: Server) {
        // The first look is at once. After that, only at devices that are offline,
        // unless the user is waiting: a sleeping laptop notices late that a
        // connection is gone.
        let mut everyone = true;
        loop {
            if let Err(e) = self.download(&server, everyone).await {
                tracing::info!("could not look for tabs online: {e:#}");
            }
            everyone = timeout(DOWNLOAD_EVERY, self.0.download.notified())
                .await
                .is_ok();
        }
    }

    async fn download(&self, server: &Server, everyone: bool) -> Result<()> {
        for (peer, address) in self.0.trust.mailboxes()? {
            if !everyone && lock(&self.0.sessions).contains_key(&peer) {
                continue;
            }
            let known = self.0.trust.tabs_version(peer)?;
            let read = server.read::<OnlineCopy>(&address, known).await;
            let (version, copy) = match read {
                Ok(Some(found)) => found,
                Ok(None) => continue,
                Err(e) => {
                    tracing::info!("could not read {}'s tabs online: {e:#}", peer.fmt_short());
                    continue;
                }
            };
            if copy.workspace.as_ref().is_some_and(|w| w.check().is_err()) {
                continue;
            }
            // The device may have connected and sent newer tabs in the meantime.
            if version > self.0.trust.tabs_version(peer)? {
                let changed = copy.changed.min(now());
                self.0
                    .trust
                    .save_tabs(peer, copy.workspace.as_ref(), changed, version)?;
                self.emit(Event::TabsChanged);
            }
        }
        Ok(())
    }
}
