from enum import Enum


class CreateCreditPackCheckoutBodyPackSku(str, Enum):
    AGENCY_6800 = "agency_6800"
    BOOST_750 = "boost_750"
    GROWTH_2400 = "growth_2400"

    def __str__(self) -> str:
        return str(self.value)
