local multiplier = 1.25

function on_map_load(map_id)
    ds2.log("Hello Majula loaded map " .. map_id)
end

function on_damage_calc(attacker_id, defender_id, base_damage)
    return base_damage * multiplier
end
