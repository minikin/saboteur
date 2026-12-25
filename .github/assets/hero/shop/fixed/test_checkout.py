from checkout import checkout


def test_shipping_is_added():
    assert checkout([(1000, 2)]) == 2490


def test_large_orders_ship_free():
    assert checkout([(3000, 2)]) == 6000


def test_coupon_takes_ten_percent():
    assert checkout([(4000, 2)], "SAVE10") == 7200


def test_an_order_at_the_limit_ships_free():
    assert checkout([(5000, 1)]) == 5000


def test_the_coupon_counts_before_shipping():
    assert checkout([(5500, 1)], "SAVE10") == 5440


def test_an_unknown_coupon_is_ignored():
    assert checkout([(6000, 1)], "SAVE20") == 6000


def test_the_discount_is_rounded_down():
    assert checkout([(6009, 1)], "SAVE10") == 5409
