(module
  (func (export "on_damage_calc") (param i32 i32 f64) (result f64)
    local.get 2
    f64.const 1.5
    f64.mul))
