CREATE TABLE products (
  sku TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  stock INTEGER NOT NULL
);
INSERT INTO products (sku, name, stock) VALUES
  ('MUG-01', 'Blue mug', 12),
  ('TEA-02', 'Green tea', 0);
