//! Installation choices are independent of requests to change Titanium's
//! loose files. Binding a client or reading a receipt never requests a switch.
use super::*;
use crate::pack_change::Activation;
use eq_install::repair::{graphics, maps};

pub(super) struct Client {
    root: PathBuf,
    ma: bool,
    stock: BTreeSet<String>,
    protected: bool,
    requested: Activation,
}

fn loose_map(path: &str) -> bool {
    path.split_once('/')
        .is_some_and(|(dir, name)| dir.eq_ignore_ascii_case("maps") && !name.contains('/'))
}

impl Catalog {
    pub(super) fn bind_client(&mut self, root: &Path, ma: bool) {
        if self.name != torrents::NAME
            || self
                .client
                .as_ref()
                .is_some_and(|c| c.root == root && c.ma == ma)
        {
            return;
        }
        if let Err(error) = self.load_client(root, ma) {
            self.client = None;
            self.conflict = Some(error.to_string());
        }
    }

    fn load_client(&mut self, root: &Path, ma: bool) -> Result<()> {
        let profile = self.profiles.first().context("No pack list available")?;
        if profile != &self.profile {
            self.switch_profile(profile.clone())?;
        }
        // Both clients download from the primary profile. Identify stock
        // components by their destinations, not publisher names or order.
        let ids: Vec<_> = self
            .options
            .iter()
            .filter(|o| o.kind == Kind::Map)
            .map(|o| o.id.clone())
            .collect();
        let stock: BTreeSet<_> = manifest::resolve(&self.bytes, &self.profile, &ids)?
            .files
            .into_iter()
            .filter(|f| loose_map(&f.path))
            .map(|f| f.component)
            .collect();

        let active = maps::active_pack(root);
        let protected = !matches!(active, Ok(None)) || maps::pending(root).unwrap_or(true);
        let maps = active.ok().flatten();
        let graphics = (!ma)
            .then(|| graphics::active_pack(root).ok().flatten())
            .flatten();
        for option in &self.options {
            if !option.graphics && option.kind != Kind::Map {
                continue;
            }
            // Leave Content and UI skins alone. Never carry a pending switch
            // between clients or treat MA's installed packs as active.
            self.extras.remove(&option.id);
            let selected = if option.graphics { &graphics } else { &maps };
            if !ma && selected.as_ref() == Some(&option.id) {
                self.extras.insert(option.id.clone());
            }
        }
        self.client = Some(Client {
            root: root.to_owned(),
            ma,
            stock,
            protected,
            requested: Activation::default(),
        });
        self.conflict = self.selection().err().map(|e| e.to_string());
        Ok(())
    }

    pub(super) fn activation(&self) -> Activation {
        self.client
            .as_ref()
            .map(|c| c.requested.clone())
            .unwrap_or_default()
    }

    pub(super) fn activation_done(&mut self) {
        if let Some(client) = &mut self.client {
            if let Some(maps) = client.requested.maps.take() {
                client.protected = maps.is_some();
            }
            client.requested.graphics = None;
        }
    }

    pub(super) fn titanium_choices(&self) -> bool {
        self.client.as_ref().is_some_and(|c| !c.ma)
    }

    pub(super) fn show_choice(&self, item: &manifest::Choice) -> bool {
        !self
            .client
            .as_ref()
            .is_some_and(|c| c.stock.contains(&item.id) && (!c.ma || c.protected))
    }

    pub(super) fn request_pack(&mut self, graphics: bool, id: Option<String>) {
        let Some(client) = &mut self.client else {
            return;
        };
        if client.ma {
            return;
        }
        for item in &self.options {
            if (graphics && item.graphics) || (!graphics && item.kind == Kind::Map) {
                self.extras.remove(&item.id);
                if Some(&item.id) == id.as_ref()
                    || (!graphics
                        && id.is_none()
                        && !client.protected
                        && client.stock.contains(&item.id))
                {
                    self.extras.insert(item.id.clone());
                }
            }
        }
        if graphics {
            client.requested.graphics = Some(id);
        } else {
            client.requested.maps = Some(id);
        }
    }

    pub(super) fn protect_maps(&self, selection: &mut Selection) {
        let Some(client) = &self.client else { return };
        if !selection.files.iter().any(|file| loose_map(&file.path)) {
            return;
        }
        // A second launcher may have switched packs after this view opened.
        // An unreadable record is never permission to replace loose maps.
        if client.protected
            || matches!(client.requested.maps, Some(Some(_)))
            || !matches!(maps::active_pack(&client.root), Ok(None))
            || maps::pending(&client.root).unwrap_or(true)
        {
            selection.files.retain(|file| {
                if loose_map(&file.path) {
                    selection.excluded.push(file.path.clone());
                    false
                } else {
                    true
                }
            });
            selection.excluded.sort();
        }
    }
}
