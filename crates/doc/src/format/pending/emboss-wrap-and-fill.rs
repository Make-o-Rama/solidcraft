//! An Emboss can wrap its profiles round a cylindrical wall as a sticker (`wrap: true`), scale
//! them so a width goes once round (`wrap_width`), and for a deboss make the inlay that fills its
//! pockets as a new body (`fill`: its name). A design saved before has none of them and is built
//! as before. The last release ignores the three fields it does not know: it builds such an
//! Emboss as a plain one (a wrap on one wall face, or a projection) and makes no inlay body.
