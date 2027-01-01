use std::sync::{
    LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard,
};

pub trait PoisonRecover<G> {
    fn recovered(self) -> G;
}

impl<G> PoisonRecover<G> for LockResult<G> {
    fn recovered(self) -> G {
        self.unwrap_or_else(PoisonError::into_inner)
    }
}

pub trait LockExt<T: ?Sized> {
    fn locked(&self) -> MutexGuard<'_, T>;
}

impl<T: ?Sized> LockExt<T> for Mutex<T> {
    fn locked(&self) -> MutexGuard<'_, T> {
        self.lock().recovered()
    }
}

pub trait RwLockExt<T: ?Sized> {
    fn read_now(&self) -> RwLockReadGuard<'_, T>;
    fn write_now(&self) -> RwLockWriteGuard<'_, T>;
}

impl<T: ?Sized> RwLockExt<T> for RwLock<T> {
    fn read_now(&self) -> RwLockReadGuard<'_, T> {
        self.read().recovered()
    }

    fn write_now(&self) -> RwLockWriteGuard<'_, T> {
        self.write().recovered()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn locked_recovers_a_poisoned_mutex() {
        let m = Arc::new(Mutex::new(1));
        let poisoner = Arc::clone(&m);
        std::thread::spawn(move || {
            let _g = poisoner.locked();
            panic!("poison");
        })
        .join()
        .ok();
        assert!(m.is_poisoned());
        *m.locked() += 1;
        assert_eq!(*m.locked(), 2);
    }

    #[test]
    fn read_now_and_write_now_recover_a_poisoned_rwlock() {
        let l = Arc::new(RwLock::new(1));
        let poisoner = Arc::clone(&l);
        std::thread::spawn(move || {
            let _g = poisoner.write_now();
            panic!("poison");
        })
        .join()
        .ok();
        assert!(l.is_poisoned());
        *l.write_now() += 1;
        assert_eq!(*l.read_now(), 2);
    }
}
