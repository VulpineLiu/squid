rule SquidIntelDeliveryProbe
{
    meta:
        description = "Squid rule-pack delivery probe"
        family = "delivery-test"
    strings:
        $marker = "SQUID-INTEL-DELIVERY-PROBE-2026-12-28" ascii
    condition:
        $marker
}
