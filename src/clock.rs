use crate::model::Vector;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Before,
    After,
    Equal,
    Concurrent,
}

pub fn relation(a: &Vector, b: &Vector) -> Relation {
    let (mut less, mut greater) = (false, false);
    for key in a.keys().chain(b.keys()) {
        let x = a.get(key).copied().unwrap_or(0);
        let y = b.get(key).copied().unwrap_or(0);
        less |= x < y;
        greater |= x > y;
    }
    match (less, greater) {
        (true, true) => Relation::Concurrent,
        (true, false) => Relation::Before,
        (false, true) => Relation::After,
        (false, false) => Relation::Equal,
    }
}

#[derive(Debug, Clone)]
pub struct Clock {
    pub service: String,
    pub lamport: u64,
    pub vector: Vector,
}

impl Clock {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
            lamport: 0,
            vector: Vector::new(),
        }
    }
    pub fn tick(&mut self) {
        self.lamport += 1;
        *self.vector.entry(self.service.clone()).or_default() += 1;
    }
    pub fn receive(&mut self, remote_lamport: u64, remote: &Vector) {
        self.lamport = self.lamport.max(remote_lamport);
        for (k, v) in remote {
            let own = self.vector.entry(k.clone()).or_default();
            *own = (*own).max(*v);
        }
        self.tick();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merge_and_concurrency() {
        let mut a = Clock::new("a");
        let mut b = Clock::new("b");
        a.tick();
        b.tick();
        assert_eq!(relation(&a.vector, &b.vector), Relation::Concurrent);
        b.receive(a.lamport, &a.vector);
        assert_eq!(b.lamport, 2);
        assert_eq!(relation(&a.vector, &b.vector), Relation::Before);
    }
}
