use crate::memory::AddressSpace;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use common::{IpcMessage, CAP_RIGHT_ALL, CAP_RIGHT_CALL, CAP_RIGHT_READ, CAP_RIGHT_WRITE};
use spin::{Mutex, Once};
use x86_64::structures::paging::PageTableFlags;

#[derive(Clone)]
pub enum KernelObject {
    Endpoint(Arc<Mutex<IpcEndpoint>>),
    Notification(Arc<Mutex<NotificationObj>>),
    SharedMem(Arc<SharedMemObj>),
}

pub struct IpcEndpoint {
    waiting_server: Option<usize>,
    waiting_clients: VecDeque<(usize, IpcMessage)>,
    active_client: Option<(usize, IpcMessage)>,
}

impl IpcEndpoint {
    pub const fn new() -> Self {
        Self {
            waiting_server: None,
            waiting_clients: VecDeque::new(),
            active_client: None,
        }
    }

    pub fn enqueue_call(&mut self, client_idx: usize, msg: IpcMessage) -> Option<usize> {
        if let Some(srv_idx) = self.waiting_server.take() {
            self.active_client = Some((client_idx, msg));
            Some(srv_idx)
        } else {
            self.waiting_clients.push_back((client_idx, msg));
            None
        }
    }

    pub fn dequeue_recv(&mut self, srv_idx: usize) -> Option<IpcMessage> {
        if let Some((client_idx, msg)) = self.waiting_clients.pop_front() {
            self.active_client = Some((client_idx, msg));
            Some(msg)
        } else {
            self.waiting_server = Some(srv_idx);
            None
        }
    }

    pub fn complete_reply(&mut self) -> Option<usize> {
        self.active_client.take().map(|(client_idx, _)| client_idx)
    }
}

pub struct NotificationObj {
    signals: u64,
    waiting_thread: Option<usize>,
}

impl NotificationObj {
    pub const fn new() -> Self {
        Self {
            signals: 0,
            waiting_thread: None,
        }
    }

    pub fn signal(&mut self, bits: u64) -> Option<usize> {
        self.signals |= bits;
        self.waiting_thread.take()
    }

    pub fn try_consume(&mut self, thread_idx: usize) -> Option<u64> {
        if self.signals != 0 {
            let s = self.signals;
            self.signals = 0;
            Some(s)
        } else {
            self.waiting_thread = Some(thread_idx);
            None
        }
    }
}

pub struct SharedMemObj {
    pub phys_addr: u64,
    pub pages: usize,
}

impl SharedMemObj {
    pub unsafe fn map_to_current(&self, virt_base: u64, writable: bool) {
        let mut flags =
            PageTableFlags::PRESENT | PageTableFlags::USER_ACCESSIBLE | PageTableFlags::BIT_9;
        if writable {
            flags |= PageTableFlags::WRITABLE;
        }
        AddressSpace::current().map_range(virt_base, self.phys_addr, self.pages, flags);
    }

    pub unsafe fn unmap_from_current(&self, virt_base: u64) {
        AddressSpace::current().unmap_range(virt_base, self.pages);
    }
}

#[derive(Clone)]
pub struct CapSlot {
    pub obj: KernelObject,
    pub rights: u8,
}

pub struct CSpace {
    slots: Vec<Option<CapSlot>>,
}

impl CSpace {
    pub const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub fn insert(&mut self, obj: KernelObject, rights: u8) -> usize {
        if let Some((i, slot)) = self.slots.iter_mut().enumerate().find(|(_, s)| s.is_none()) {
            *slot = Some(CapSlot { obj, rights });
            return i;
        }
        let idx = self.slots.len();
        self.slots.push(Some(CapSlot { obj, rights }));
        idx
    }

    pub fn set_slot(&mut self, idx: usize, obj: KernelObject, rights: u8) {
        if self.slots.len() <= idx {
            self.slots.resize(idx + 1, None);
        }
        self.slots[idx] = Some(CapSlot { obj, rights });
    }

    pub fn get(&self, slot: usize, required_rights: u8) -> Option<&CapSlot> {
        let cap = self.slots.get(slot)?.as_ref()?;
        ((cap.rights & required_rights) == required_rights).then_some(cap)
    }

    pub fn mint(&mut self, src_slot: usize, new_rights: u8) -> Option<usize> {
        let src = self.slots.get(src_slot)?.as_ref()?.clone();
        let attenuated_rights = src.rights & new_rights & CAP_RIGHT_ALL;
        Some(self.insert(src.obj, attenuated_rights))
    }

    pub fn drop_slot(&mut self, slot: usize) -> bool {
        if let Some(entry @ Some(_)) = self.slots.get_mut(slot) {
            *entry = None;
            return true;
        }
        false
    }

    pub fn revoke_all(&mut self) -> usize {
        let revoked = self.slots.iter().filter(|s| s.is_some()).count();
        self.slots.clear();
        revoked
    }
}

pub struct SystemObjects {
    pub init_ep: KernelObject,
    pub ready_notif: KernelObject,
    pub vfs_ep: KernelObject,
    pub net_ep: KernelObject,
}

pub static SYSTEM_OBJECTS: Once<SystemObjects> = Once::new();

pub fn init() {
    SYSTEM_OBJECTS.call_once(|| SystemObjects {
        init_ep: KernelObject::Endpoint(Arc::new(Mutex::new(IpcEndpoint::new()))),
        ready_notif: KernelObject::Notification(Arc::new(Mutex::new(NotificationObj::new()))),
        vfs_ep: KernelObject::Endpoint(Arc::new(Mutex::new(IpcEndpoint::new()))),
        net_ep: KernelObject::Endpoint(Arc::new(Mutex::new(IpcEndpoint::new()))),
    });
}

pub fn build_service_cspace(service_name: &str) -> CSpace {
    let mut cspace = CSpace::new();
    let Some(sys) = SYSTEM_OBJECTS.get() else {
        return cspace;
    };

    match service_name {
        "init" => {
            cspace.set_slot(0, sys.init_ep.clone(), CAP_RIGHT_ALL);
            cspace.set_slot(1, sys.ready_notif.clone(), CAP_RIGHT_ALL);
            cspace.set_slot(2, sys.vfs_ep.clone(), CAP_RIGHT_ALL);
            cspace.set_slot(3, sys.net_ep.clone(), CAP_RIGHT_ALL);
        }
        "vfs_server" => {
            cspace.set_slot(1, sys.ready_notif.clone(), CAP_RIGHT_WRITE);
            cspace.set_slot(2, sys.vfs_ep.clone(), CAP_RIGHT_READ | CAP_RIGHT_WRITE);
        }
        "net_server" => {
            cspace.set_slot(1, sys.ready_notif.clone(), CAP_RIGHT_WRITE);
            cspace.set_slot(3, sys.net_ep.clone(), CAP_RIGHT_READ | CAP_RIGHT_WRITE);
        }
        "shell" => {
            cspace.set_slot(0, sys.init_ep.clone(), CAP_RIGHT_CALL);
            cspace.set_slot(2, sys.vfs_ep.clone(), CAP_RIGHT_CALL);
            cspace.set_slot(3, sys.net_ep.clone(), CAP_RIGHT_CALL);
        }
        _ => {}
    }
    cspace
}
