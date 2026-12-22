//! Geometría de pantalla: puntos, rectángulos y detección de borde.
//!
//! Coordenadas globales con origen arriba a la izquierda y `y` hacia abajo,
//! tanto en Windows como en macOS (pantalla principal).

use crate::config::Edge;

/// Distancia (px) a la que se recoloca el cursor tras cruzar un borde, para no rebotar.
pub const EDGE_INSET: f64 = 20.0;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
}

impl Rect {
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub fn from_size(width: f64, height: f64) -> Self {
        Self {
            left: 0.0,
            top: 0.0,
            right: width,
            bottom: height,
        }
    }

    pub fn center(&self) -> Point {
        Point {
            x: (self.left + self.right) / 2.0,
            y: (self.top + self.bottom) / 2.0,
        }
    }
}

/// `true` si el punto toca el borde indicado de la pantalla.
pub fn at_edge(p: Point, edge: Edge, r: Rect) -> bool {
    match edge {
        Edge::Left => p.x <= r.left,
        Edge::Right => p.x >= r.right - 1.0,
        Edge::Top => p.y <= r.top,
        Edge::Bottom => p.y >= r.bottom - 1.0,
    }
}

/// Recoloca el punto a `EDGE_INSET` píxeles dentro del borde indicado,
/// conservando la coordenada paralela al borde.
pub fn inset_from(p: Point, edge: Edge, r: Rect) -> Point {
    let x = p.x.clamp(r.left, r.right - 1.0);
    let y = p.y.clamp(r.top, r.bottom - 1.0);
    match edge {
        Edge::Left => Point {
            x: r.left + EDGE_INSET,
            y,
        },
        Edge::Right => Point {
            x: r.right - 1.0 - EDGE_INSET,
            y,
        },
        Edge::Top => Point {
            x,
            y: r.top + EDGE_INSET,
        },
        Edge::Bottom => Point {
            x,
            y: r.bottom - 1.0 - EDGE_INSET,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        left: 0.0,
        top: 0.0,
        right: 1920.0,
        bottom: 1080.0,
    };

    #[test]
    fn detects_each_edge() {
        assert!(at_edge(Point { x: 0.0, y: 500.0 }, Edge::Left, SCREEN));
        assert!(!at_edge(Point { x: 1.0, y: 500.0 }, Edge::Left, SCREEN));
        assert!(at_edge(
            Point {
                x: 1919.0,
                y: 500.0
            },
            Edge::Right,
            SCREEN
        ));
        assert!(!at_edge(
            Point {
                x: 1918.0,
                y: 500.0
            },
            Edge::Right,
            SCREEN
        ));
        assert!(at_edge(Point { x: 900.0, y: 0.0 }, Edge::Top, SCREEN));
        assert!(at_edge(
            Point {
                x: 900.0,
                y: 1079.0
            },
            Edge::Bottom,
            SCREEN
        ));
        assert!(!at_edge(
            Point {
                x: 900.0,
                y: 1078.0
            },
            Edge::Bottom,
            SCREEN
        ));
    }

    #[test]
    fn inset_moves_inside_and_keeps_parallel_coordinate() {
        let p = inset_from(
            Point {
                x: 1919.0,
                y: 300.0,
            },
            Edge::Right,
            SCREEN,
        );
        assert_eq!(
            p,
            Point {
                x: 1919.0 - EDGE_INSET,
                y: 300.0
            }
        );

        let p = inset_from(Point { x: 0.0, y: 300.0 }, Edge::Left, SCREEN);
        assert_eq!(
            p,
            Point {
                x: EDGE_INSET,
                y: 300.0
            }
        );

        let p = inset_from(Point { x: 400.0, y: 0.0 }, Edge::Top, SCREEN);
        assert_eq!(
            p,
            Point {
                x: 400.0,
                y: EDGE_INSET
            }
        );

        let p = inset_from(
            Point {
                x: 400.0,
                y: 1079.0,
            },
            Edge::Bottom,
            SCREEN,
        );
        assert_eq!(
            p,
            Point {
                x: 400.0,
                y: 1079.0 - EDGE_INSET
            }
        );
    }

    #[test]
    fn inset_point_is_not_at_edge() {
        for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
            let p = inset_from(Point { x: 960.0, y: 540.0 }, edge, SCREEN);
            assert!(!at_edge(p, edge, SCREEN), "{edge:?} rebota");
        }
    }
}
