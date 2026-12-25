from checkout import checkout


def test_shipping_is_added():
    assert checkout([(1000, 2)]) == 2490
