-- Quillmoor Tea Co. — SQLite schema.
-- Production creates the database once from this file, then loads seed.sql (a dump of the live data).
-- Times are stored as UTC text in SQLite's own format: 'YYYY-MM-DD HH:MM:SS'.

CREATE TABLE users (
  id            INTEGER PRIMARY KEY AUTOINCREMENT,
  email         TEXT    NOT NULL UNIQUE,            -- always stored lower-case
  password_hash TEXT    NOT NULL,                   -- bcrypt: $2y$ (old PHP shop) or $2b$ (this app)
  name          TEXT    NOT NULL,
  role          TEXT    NOT NULL DEFAULT 'customer' CHECK (role IN ('customer', 'admin')),
  created_at    TEXT    NOT NULL DEFAULT (datetime('now')),
  last_login_at TEXT,
  deleted_at    TEXT                                -- soft delete: closed accounts cannot sign in
);

CREATE TABLE categories (
  id       INTEGER PRIMARY KEY AUTOINCREMENT,
  slug     TEXT    NOT NULL UNIQUE,
  name     TEXT    NOT NULL,
  position INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE products (
  id          INTEGER PRIMARY KEY AUTOINCREMENT,
  category_id INTEGER NOT NULL REFERENCES categories (id),
  slug        TEXT    NOT NULL UNIQUE,
  name        TEXT    NOT NULL,
  description TEXT    NOT NULL DEFAULT '',
  price_cents INTEGER NOT NULL CHECK (price_cents > 0),
  stock       INTEGER NOT NULL DEFAULT 0 CHECK (stock >= 0),
  is_active   INTEGER NOT NULL DEFAULT 1,           -- 0 hides the product everywhere
  created_at  TEXT    NOT NULL,
  updated_at  TEXT    NOT NULL
);
CREATE INDEX products_category_id ON products (category_id);

CREATE TABLE product_images (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  product_id INTEGER NOT NULL REFERENCES products (id) ON DELETE CASCADE,
  path       TEXT    NOT NULL,                      -- relative to UPLOAD_DIR, served at /uploads/<path>
  alt        TEXT    NOT NULL DEFAULT '',
  position   INTEGER NOT NULL DEFAULT 1,
  created_at TEXT    NOT NULL
);
CREATE INDEX product_images_product_id ON product_images (product_id, position);

CREATE TABLE orders (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id          INTEGER NOT NULL REFERENCES users (id),
  status           TEXT    NOT NULL DEFAULT 'placed' CHECK (status IN ('placed', 'shipped', 'cancelled')),
  total_cents      INTEGER NOT NULL,                -- items + shipping
  shipping_cents   INTEGER NOT NULL DEFAULT 0,
  ship_name        TEXT    NOT NULL,
  ship_line1       TEXT    NOT NULL,
  ship_city        TEXT    NOT NULL,
  ship_postal_code TEXT    NOT NULL,
  ship_country     TEXT    NOT NULL DEFAULT 'CA',
  created_at       TEXT    NOT NULL
);
CREATE INDEX orders_user_id ON orders (user_id, created_at);

CREATE TABLE order_items (
  id               INTEGER PRIMARY KEY AUTOINCREMENT,
  order_id         INTEGER NOT NULL REFERENCES orders (id) ON DELETE CASCADE,
  product_id       INTEGER NOT NULL REFERENCES products (id),
  quantity         INTEGER NOT NULL CHECK (quantity > 0),
  unit_price_cents INTEGER NOT NULL                 -- price at the time of the order
);
CREATE INDEX order_items_order_id ON order_items (order_id);
