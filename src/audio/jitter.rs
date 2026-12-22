//! Búfer de reordenación y de latencia para el audio recibido.
//!
//! Los paquetes llegan por TCP, así que pueden llegar a ráfagas tras un bache de red. El búfer:
//! - espera a tener `prebuffer` paquetes antes de empezar a reproducir (absorbe el jitter),
//! - entrega los paquetes en orden de secuencia,
//! - marca como perdido un paquete ausente cuando ya hay paquetes posteriores (el decodificador
//!   Opus lo rellena con PLC, ocultación de pérdidas),
//! - descarta los paquetes que llegan tarde y limita la latencia acumulada a `max_len` paquetes.

use std::collections::BTreeMap;

/// Qué entregar al reproductor en este turno de 20 ms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Playout {
    /// El paquete esperado, listo para decodificar.
    Packet(Vec<u8>),
    /// Falta el paquete esperado pero hay posteriores: que el decodificador lo oculte.
    Lost,
    /// Nada que reproducir todavía (arranque o silencio de la red).
    Wait,
}

#[derive(Debug)]
pub struct JitterBuffer {
    packets: BTreeMap<u32, Vec<u8>>,
    /// Siguiente secuencia que toca reproducir; `None` hasta el arranque.
    next: Option<u32>,
    prebuffer: usize,
    max_len: usize,
    /// Paquetes descartados por llegar tarde o por exceso de latencia (para diagnóstico).
    dropped: u64,
}

impl JitterBuffer {
    /// `prebuffer` paquetes para arrancar y `max_len` como techo de latencia.
    pub fn new(prebuffer: usize, max_len: usize) -> Self {
        assert!(
            prebuffer >= 1 && max_len >= prebuffer,
            "búfer mal dimensionado"
        );
        Self {
            packets: BTreeMap::new(),
            next: None,
            prebuffer,
            max_len,
            dropped: 0,
        }
    }

    /// Guarda un paquete recibido. Devuelve `false` si se descartó (duplicado o tardío).
    pub fn push(&mut self, seq: u32, payload: Vec<u8>) -> bool {
        if self.next.is_some_and(|next| seq < next) || self.packets.contains_key(&seq) {
            self.dropped += 1;
            return false;
        }
        self.packets.insert(seq, payload);
        true
    }

    /// Decide qué reproducir ahora. Llamar una vez por cada periodo de 20 ms.
    pub fn pop(&mut self) -> Playout {
        if self.next.is_none() {
            if self.packets.len() < self.prebuffer {
                return Playout::Wait;
            }
            self.next = self.packets.keys().next().copied();
        }

        // Exceso de latencia: se tiran los paquetes más viejos hasta el techo y se reanuda
        // desde el más viejo que queda.
        if self.packets.len() > self.max_len {
            while self.packets.len() > self.max_len {
                if let Some((&oldest, _)) = self.packets.iter().next() {
                    self.packets.remove(&oldest);
                    self.dropped += 1;
                }
            }
            self.next = self.packets.keys().next().copied();
        }

        let next = self.next.expect("arrancado arriba");
        if let Some(payload) = self.packets.remove(&next) {
            self.next = Some(next.wrapping_add(1));
            return Playout::Packet(payload);
        }
        match self.packets.keys().next().copied() {
            // Sin datos: silencio, sin ocultar nada. Al volver la red se retoma desde `next`.
            None => Playout::Wait,
            // Hay paquetes posteriores: el esperado se ha perdido de verdad.
            Some(first) => {
                // Si el hueco es mayor que la ventana, saltamos directamente al primer paquete.
                let skip_to = if first.wrapping_sub(next) as usize > self.max_len {
                    first
                } else {
                    next.wrapping_add(1)
                };
                self.next = Some(skip_to);
                Playout::Lost
            }
        }
    }

    /// Paquetes descartados hasta ahora.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(tag: u8) -> Vec<u8> {
        vec![tag]
    }

    #[test]
    fn waits_for_the_prebuffer_before_playing() {
        let mut jitter = JitterBuffer::new(3, 10);
        jitter.push(0, p(0));
        jitter.push(1, p(1));
        assert_eq!(jitter.pop(), Playout::Wait);
        jitter.push(2, p(2));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        assert_eq!(jitter.pop(), Playout::Packet(p(1)));
        assert_eq!(jitter.pop(), Playout::Packet(p(2)));
    }

    #[test]
    fn reorders_packets_that_arrive_out_of_order() {
        let mut jitter = JitterBuffer::new(2, 10);
        jitter.push(1, p(1));
        jitter.push(0, p(0));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        assert_eq!(jitter.pop(), Playout::Packet(p(1)));
    }

    #[test]
    fn reports_a_loss_when_later_packets_are_already_there() {
        let mut jitter = JitterBuffer::new(1, 10);
        jitter.push(0, p(0));
        jitter.push(2, p(2));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        assert_eq!(jitter.pop(), Playout::Lost);
        assert_eq!(jitter.pop(), Playout::Packet(p(2)));
    }

    #[test]
    fn late_and_duplicate_packets_are_dropped() {
        let mut jitter = JitterBuffer::new(1, 10);
        assert!(jitter.push(0, p(0)));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        assert!(!jitter.push(0, p(9)), "llegó tarde");
        assert!(jitter.push(1, p(1)));
        assert!(!jitter.push(1, p(1)), "duplicado");
        assert_eq!(jitter.dropped(), 2);
    }

    #[test]
    fn silence_waits_instead_of_concealing() {
        let mut jitter = JitterBuffer::new(1, 10);
        jitter.push(0, p(0));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        assert_eq!(jitter.pop(), Playout::Wait);
        jitter.push(1, p(1));
        assert_eq!(jitter.pop(), Playout::Packet(p(1)));
    }

    #[test]
    fn latency_is_capped_by_dropping_the_oldest_packets() {
        let mut jitter = JitterBuffer::new(1, 3);
        for seq in 0..10 {
            jitter.push(seq, p(seq as u8));
        }
        assert_eq!(jitter.pop(), Playout::Packet(p(7)));
        assert_eq!(jitter.pop(), Playout::Packet(p(8)));
        assert_eq!(jitter.pop(), Playout::Packet(p(9)));
        assert_eq!(jitter.dropped(), 7);
    }

    #[test]
    fn a_huge_gap_skips_straight_to_the_next_packet() {
        let mut jitter = JitterBuffer::new(1, 2);
        jitter.push(0, p(0));
        assert_eq!(jitter.pop(), Playout::Packet(p(0)));
        jitter.push(100, p(100));
        jitter.push(101, p(101));
        assert_eq!(jitter.pop(), Playout::Lost);
        assert_eq!(jitter.pop(), Playout::Packet(p(100)));
    }
}
