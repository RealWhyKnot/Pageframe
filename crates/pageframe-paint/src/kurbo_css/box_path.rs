use kurbo::{BezPath, PathEl, Point, Rect, Shape};

#[derive(Debug, Clone)]
pub(crate) enum BoxPath {
    Open(Rect),
    Closed(Rect),
    Curved(BezPath),
}

pub(crate) enum BoxPathElements<'path> {
    Sharp { rect: Rect, index: u8, count: u8 },
    Curved(std::iter::Copied<std::slice::Iter<'path, PathEl>>),
}

impl Iterator for BoxPathElements<'_> {
    type Item = PathEl;

    fn next(&mut self) -> Option<PathEl> {
        match self {
            Self::Sharp { rect, index, count } => {
                if *index >= *count {
                    return None;
                }
                let element = sharp_element(*rect, *index);
                *index += 1;
                Some(element)
            }
            Self::Curved(elements) => elements.next(),
        }
    }
}

fn sharp_element(rect: Rect, index: u8) -> PathEl {
    match index {
        0 => PathEl::MoveTo(Point::new(rect.x0, rect.y0)),
        1 => PathEl::LineTo(Point::new(rect.x1, rect.y0)),
        2 => PathEl::LineTo(Point::new(rect.x1, rect.y1)),
        3 => PathEl::LineTo(Point::new(rect.x0, rect.y1)),
        _ => PathEl::ClosePath,
    }
}

const fn sharp_elements(rect: Rect, count: u8) -> BoxPathElements<'static> {
    BoxPathElements::Sharp {
        rect,
        index: 0,
        count,
    }
}

impl Shape for BoxPath {
    type PathElementsIter<'iter> = BoxPathElements<'iter>;

    fn path_elements(&self, _tolerance: f64) -> BoxPathElements<'_> {
        match self {
            Self::Open(rect) => sharp_elements(*rect, 4),
            Self::Closed(rect) => sharp_elements(*rect, 5),
            Self::Curved(path) => BoxPathElements::Curved(path.elements().iter().copied()),
        }
    }

    fn area(&self) -> f64 {
        match self {
            Self::Open(rect) | Self::Closed(rect) => Shape::area(rect),
            Self::Curved(path) => Shape::area(path),
        }
    }

    fn perimeter(&self, accuracy: f64) -> f64 {
        match self {
            Self::Open(rect) | Self::Closed(rect) => Shape::perimeter(rect, accuracy),
            Self::Curved(path) => Shape::perimeter(path, accuracy),
        }
    }

    fn winding(&self, pt: Point) -> i32 {
        match self {
            Self::Open(rect) | Self::Closed(rect) => Shape::winding(rect, pt),
            Self::Curved(path) => Shape::winding(path, pt),
        }
    }

    fn bounding_box(&self) -> Rect {
        match self {
            Self::Open(rect) | Self::Closed(rect) => rect.abs(),
            Self::Curved(path) => Shape::bounding_box(path),
        }
    }
}
