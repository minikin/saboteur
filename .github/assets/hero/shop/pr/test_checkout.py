from checkout import checkout


def test_shipping_is_added():
    assert checkout([(1000, 2)]) == 2490


def test_large_orders_ship_free():
    assert checkout([(3000, 2)]) == 6000


def test_coupon_takes_ten_percent():
    assert checkout([(4000, 2)], "SAVE10") == 7200
